//! Portable macOS `.app` bundle verifier (`bundle-verify`).

use super::acquire_manifest::{load_acquire_manifest, ACQUIRE_MANIFEST_FILENAME};
use super::macos_bundle::is_macho_file;
#[cfg(target_os = "macos")]
use crate::bundle_codesign::verify_bundle_codesign_fast;
use crate::bundle_common::{
    extract_plist_string, is_appledouble_sidecar,
    scan_shader_cache, volume_supports_native_xattrs,
};
use anyhow::Result;
use port_manifest::GameManifest;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Options controlling [`verify_app_bundle_with_options`].
#[derive(Debug, Clone, Default)]
pub struct VerifyBundleOptions {
    /// When `true`, bypass any cached `CDHash` signing receipt and re-hash every sealed
    /// resource in `Contents/_CodeSignature/CodeResources` byte-for-byte in parallel.
    pub full_rehash: bool,
}

/// Outcome of a single `.app` portability check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BundleCheckStatus {
    Pass,
    Warn,
    Fail,
}

/// One diagnostic check from [`verify_app_bundle`].
#[derive(Debug, Clone)]
pub struct BundleCheck {
    pub name: String,
    pub status: BundleCheckStatus,
    pub detail: String,
}

/// Full portability and self-containment verification report for a macOS `.app` bundle.
#[derive(Debug, Clone)]
pub struct BundleVerifyReport {
    pub steam_ipc: &'static str,
    pub gpu_family: Option<dxil_metal::GpuFamily>,
    pub app_path: PathBuf,
    pub checks: Vec<BundleCheck>,
}

impl BundleVerifyReport {
    pub fn passed(&self) -> bool {
        self.checks
            .iter()
            .all(|c| c.status != BundleCheckStatus::Fail)
    }

    pub fn fail_count(&self) -> usize {
        self.checks
            .iter()
            .filter(|c| c.status == BundleCheckStatus::Fail)
            .count()
    }

    pub fn warn_count(&self) -> usize {
        self.checks
            .iter()
            .filter(|c| c.status == BundleCheckStatus::Warn)
            .count()
    }
}

pub(super) fn probe_shader_helper(helper: &Path, compiler: &str) -> Result<String> {
    let out = Command::new(helper)
        .arg("--version")
        .env_clear()
        .env("PORT_SHADER_COMPILER", compiler)
        .output()?;
    anyhow::ensure!(
        out.status.success(),
        "bundled dxil-metald failed ({}): {}",
        out.status,
        String::from_utf8_lossy(&out.stderr).trim()
    );
    let version = String::from_utf8(out.stdout)?.trim().to_owned();
    anyhow::ensure!(
        version.starts_with("dxil-metald protocol v"),
        "unexpected helper version {version:?}"
    );
    Ok(version)
}

fn probe_runner(runner: &Path, manifest: &Path) -> Result<()> {
    let out = Command::new(runner)
        .env_clear()
        .args(["--knobs", "--json"])
        .output()?;
    anyhow::ensure!(
        out.status.success(),
        "port-runner --knobs failed ({}): {}",
        out.status,
        String::from_utf8_lossy(&out.stderr).trim()
    );
    let data = crate::json_output::parse_json(std::str::from_utf8(&out.stdout)?)
        .map_err(anyhow::Error::msg)?;
    let loaded = data
        .get("manifest")
        .and_then(|p| p.as_str())
        .and_then(|s| Path::new(s).canonicalize().ok());
    anyhow::ensure!(
        loaded.as_deref() == Some(&manifest.canonicalize()?)
            && data
                .get("knobs")
                .and_then(|k| k.as_array())
                .is_some_and(|knobs| !knobs.is_empty()),
        "port-runner did not report bundled manifest and knobs"
    );
    Ok(())
}

#[cfg(any(target_os = "macos", test))]
fn portability(required: &str, family: Option<String>) -> String {
    let gpu = family.map_or_else(
        || "GPU family compatibility unverified".to_owned(),
        |id| format!("precompiled for GPU family {id}"),
    );
    format!("Notarization not verified. Requires macOS {required}+ and Metal 4. {gpu}")
}

/// Verify the local package, including its runtime and deployment requirements.
pub fn verify_app_bundle(app_path: &Path) -> Result<BundleVerifyReport> {
    verify_app_bundle_with_options(app_path, &VerifyBundleOptions::default())
}

/// Like [`verify_app_bundle`], with explicit [`VerifyBundleOptions`] (e.g. `full_rehash` to
/// bypass any cached `CDHash` signing receipt and re-hash every sealed file in parallel).
pub fn verify_app_bundle_with_options(
    app_path: &Path,
    opts: &VerifyBundleOptions,
) -> Result<BundleVerifyReport> {
    #[cfg(not(target_os = "macos"))]
    let _ = opts;
    let steam_ipc = "not_applicable";
    let mut checks = Vec::new();
    let push = |checks: &mut Vec<BundleCheck>,
                name: &str,
                status: BundleCheckStatus,
                detail: String| {
        checks.push(BundleCheck {
            name: name.to_string(),
            status,
            detail,
        });
    };

    if !app_path.is_dir() {
        push(
            &mut checks,
            "bundle_root",
            BundleCheckStatus::Fail,
            format!("not a directory: {}", app_path.display()),
        );
        return Ok(BundleVerifyReport {
            steam_ipc,
            app_path: app_path.to_path_buf(),
            gpu_family: None,
            checks,
        });
    }

    let canon_app = fs::canonicalize(app_path).unwrap_or_else(|_| app_path.to_path_buf());
    let contents = app_path.join("Contents");
    let macos_dir = contents.join("MacOS");
    let frameworks_dir = contents.join("Frameworks");
    let resources_dir = contents.join("Resources");

    // 1. Info.plist + CFBundleExecutable
    let plist_path = contents.join("Info.plist");
    let mut bundle_executable: Option<String> = None;
    let mut expected_static = None;
    if !plist_path.is_file() {
        push(
            &mut checks,
            "info_plist",
            BundleCheckStatus::Fail,
            "missing Contents/Info.plist".to_string(),
        );
    } else {
        let plist_xml = fs::read_to_string(&plist_path).unwrap_or_default();
        bundle_executable = extract_plist_string(&plist_xml, "CFBundleExecutable");
        expected_static = extract_plist_string(&plist_xml, crate::static_aot::PLIST_KEY);
        #[cfg(target_os = "macos")]
        {
            let lint = Command::new("/usr/bin/plutil")
                .args(["-lint", &plist_path.to_string_lossy()])
                .output();
            match lint {
                Ok(o) if o.status.success() => push(
                    &mut checks,
                    "info_plist",
                    BundleCheckStatus::Pass,
                    format!(
                        "valid XML (CFBundleExecutable={})",
                        bundle_executable.as_deref().unwrap_or("<missing>")
                    ),
                ),
                Ok(o) => push(
                    &mut checks,
                    "info_plist",
                    BundleCheckStatus::Fail,
                    format!(
                        "plutil -lint failed: {}",
                        String::from_utf8_lossy(&o.stderr).trim()
                    ),
                ),
                Err(e) => push(
                    &mut checks,
                    "info_plist",
                    BundleCheckStatus::Warn,
                    format!("could not invoke plutil: {e}"),
                ),
            }
        }
        #[cfg(not(target_os = "macos"))]
        push(
            &mut checks,
            "info_plist",
            BundleCheckStatus::Pass,
            format!(
                "present (CFBundleExecutable={})",
                bundle_executable.as_deref().unwrap_or("<missing>")
            ),
        );

        let privacy_issues = audit_info_plist_privacy_keys(&plist_xml);
        if privacy_issues.is_empty() {
            push(
                &mut checks,
                "privacy_usage_descriptions",
                BundleCheckStatus::Pass,
                "NSRemovableVolumesUsageDescription present; zero broad/unused TCC usage descriptions"
                    .to_string(),
            );
        } else {
            push(
                &mut checks,
                "privacy_usage_descriptions",
                BundleCheckStatus::Fail,
                privacy_issues.join("; "),
            );
        }
    }

    let minimum = extract_plist_string(
        &fs::read_to_string(&plist_path).unwrap_or_default(),
        "LSMinimumSystemVersion",
    );
    let required = dxil_metal::compiler::DEFAULT_MIN_MACOS;
    push(
        &mut checks,
        "deployment_target",
        if minimum.as_deref() == Some(required) {
            BundleCheckStatus::Pass
        } else {
            BundleCheckStatus::Fail
        },
        format!("requires macOS {required} or later and Metal 4 (plist {minimum:?})"),
    );

    // 2. Core executables
    let launcher_path = bundle_executable.as_ref().map(|e| macos_dir.join(e));
    match launcher_path {
        Some(ref p) if p.parent() == Some(&macos_dir) && is_macho_file(p) => push(
            &mut checks,
            "launcher_executable",
            BundleCheckStatus::Pass,
            format!("{}", p.file_name().unwrap_or_default().to_string_lossy()),
        ),
        _ => push(
            &mut checks,
            "launcher_executable",
            BundleCheckStatus::Fail,
            format!(
                "missing Contents/MacOS/{}",
                bundle_executable.as_deref().unwrap_or("<unset>")
            ),
        ),
    }

    let runner_path = macos_dir.join("port-runner");
    let aw2_runner_path = macos_dir.join("aw2-loader");
    let has_port_runner = is_macho_file(&runner_path);
    if has_port_runner || (!runner_path.exists() && is_macho_file(&aw2_runner_path)) {
        let which = if has_port_runner {
            "port-runner"
        } else {
            "aw2-loader"
        };
        let sz_mb = fs::metadata(if has_port_runner {
            &runner_path
        } else {
            &aw2_runner_path
        })
        .map(|m| m.len() as f64 / (1024.0 * 1024.0))
        .unwrap_or(0.0);
        push(
            &mut checks,
            "runtime_binary",
            BundleCheckStatus::Pass,
            format!("{which} ({sz_mb:.1} MiB)"),
        );
    } else {
        push(
            &mut checks,
            "runtime_binary",
            BundleCheckStatus::Fail,
            "missing Contents/MacOS/port-runner (or aw2-loader)".to_string(),
        );
    }

    match crate::bundle_common::verify_licenses(&resources_dir) {
        Ok(()) => push(&mut checks, "licenses", BundleCheckStatus::Pass, "License files present".into()),
        Err(e) => push(&mut checks, "licenses", BundleCheckStatus::Fail, e.to_string()),
    }
    let shaderd_path = macos_dir.join("dxil-metald");
    let cache_root = resources_dir.join("ShaderCache");
    let precompiled = dxil_metal::precompiled::macos_inventory_required(&cache_root)?;
    let has_vulkan = dxil_metal::vulkan_bundle::required(&contents)?;
    let sealed = precompiled || has_vulkan;
    let mut profile = None;
    let mut gpu_family = None;
    if sealed {
        if let Err(e) = crate::bundle_common::check_sealed_extras(app_path, &cache_root) {
            push(&mut checks, "precompiled_payload", BundleCheckStatus::Fail, e.to_string());
        }
    }
    if precompiled {
        use dxil_metal::precompiled::{Bundle, Platform};
        match Bundle::verify_for(&cache_root, Platform::MacOS) {
            Ok(verified) => {
                let bundle = verified.bundle;
                let min_os = extract_plist_string(
                    &fs::read_to_string(&plist_path).unwrap_or_default(),
                    "LSMinimumSystemVersion",
                );
                let target = dxil_metal::compiler::DEFAULT_MIN_MACOS;
                let status = if min_os.as_deref() == Some(target) && has_port_runner {
                    BundleCheckStatus::Pass
                } else {
                    BundleCheckStatus::Fail
                };
                push(&mut checks, "precompiled_shaders", status, format!(
                    "{} verified, compiler {}, libraries by producer {:?}, {} recorded shader requests, {} recipes, GPU family {}, requires port-runner and macOS {target} (plist {min_os:?})",
                    bundle.namespace, bundle.policy().as_str(), verified.producers,
                    bundle.requests, bundle.recipes, bundle.gpu_family));
                gpu_family = dxil_metal::GpuFamily::apple_target(bundle.gpu_family);
                profile = Some(bundle);
            }
            Err(e) => push(
                &mut checks,
                "precompiled_shaders",
                BundleCheckStatus::Fail,
                e.to_string(),
            ),
        }
    }
    let manifest_path = resources_dir.join("game.toml");
    let manifest = GameManifest::parse(&fs::read_to_string(&manifest_path).unwrap_or_default());
    let mut vulkan = None;
    if has_vulkan {
        let primary = Path::new(manifest.exe.as_deref().unwrap_or_default());
        match dxil_metal::vulkan_bundle::Package::verify(&contents, primary) {
            Ok(package) => {
                let valid = has_port_runner
                    && package.has_direct3d == precompiled
                    && profile.as_ref().is_none_or(|b| b.moltenvk)
                    && launcher_path.as_deref().is_some_and(|p| {
                        p.parent() == Some(macos_dir.as_path())
                            && is_macho_file(p)
                            && !p.is_symlink()
                    });
                if valid {
                    push(
                        &mut checks,
                        "vulkan_store",
                        BundleCheckStatus::Pass,
                        package.description(),
                    );
                    vulkan = Some(package);
                } else {
                    push(
                        &mut checks,
                        "vulkan_store",
                        BundleCheckStatus::Fail,
                        "Vulkan package requires its native launcher, renderer and matching Direct3D selection".into(),
                    );
                }
            }
            Err(e) => push(
                &mut checks,
                "vulkan_store",
                BundleCheckStatus::Fail,
                e.to_string(),
            ),
        }
    }
    if sealed {
        let (status, detail) = if shaderd_path.exists() || shaderd_path.is_symlink() {
            (
                BundleCheckStatus::Fail,
                "unexpected dxil-metald in precompiled app",
            )
        } else {
            (BundleCheckStatus::Pass, "precompiled app excludes dxil-metald")
        };
        push(&mut checks, "shader_helper", status, detail.to_owned());
    } else if is_macho_file(&shaderd_path) {
        push(
            &mut checks,
            "shader_helper",
            BundleCheckStatus::Pass,
            "Contents/MacOS/dxil-metald present".to_string(),
        );
    } else {
        push(
            &mut checks,
            "shader_helper",
            BundleCheckStatus::Fail,
            "missing Contents/MacOS/dxil-metald".to_string(),
        );
    }

    // 3. Manifest & Game payload + symlink audit across Contents/
    if manifest_path.is_file() {
        let parsed = &manifest;
        let exe_field = parsed.exe.clone().unwrap_or_default();
        let game = resources_dir.join("Game");
        let pe = super::build_plan::valid_exe(&game, &exe_field)
            .and_then(|p| fs::read(p).ok())
            .is_some_and(|data| pe_image::Pe::parse(&data).is_ok());
        let cwd = parsed
            .working_dir
            .as_deref()
            .unwrap_or(".")
            .replace('\\', "/");
        let dir = game.join(&cwd);
        let valid_dir = super::acquire_manifest::is_safe_relative_path(&cwd)
            && dir.is_dir()
            && dir.canonicalize()?.starts_with(game.canonicalize()?);
        push(&mut checks, "game_executable",
            if pe && valid_dir { BundleCheckStatus::Pass } else { BundleCheckStatus::Fail },
            format!("Game/{exe_field} (AMD64 PE32+ executable: {pe}, working_dir {cwd:?} valid: {valid_dir})"));
        let overrides = parsed
            .builtin_overrides
            .clone()
            .unwrap_or_else(|| "(none)".to_string());
        let v8_flag = parsed.v8_jitless.unwrap_or(false);
        let arg_count = parsed.split_args().len();
        let has_custom_steam_id = parsed
            .steam_app_id
            .as_deref()
            .is_some_and(|s| s.trim().eq_ignore_ascii_case("custom"));
        if parsed
            .launch_env
            .iter()
            .any(|(k, v)| !super::acquire_manifest::safe_env_entry(k, v))
            || !super::redact_launch_args(&parsed.split_args()).1.is_empty()
        {
            push(
                &mut checks,
                "game_manifest",
                BundleCheckStatus::Fail,
                "unsafe args or launch_env in Contents/Resources/game.toml".to_string(),
            );
        } else if has_custom_steam_id {
            push(
                &mut checks,
                "game_manifest",
                BundleCheckStatus::Warn,
                format!(
                    "Contents/Resources/game.toml has placeholder steam_app_id=\"custom\" (exe={exe_field:?}, v8_jitless={v8_flag}, args={arg_count})"
                ),
            );
        } else {
            push(
                &mut checks,
                "game_manifest",
                BundleCheckStatus::Pass,
                format!(
                    "Contents/Resources/game.toml (exe={exe_field:?}, v8_jitless={v8_flag}, args={arg_count}, builtin_overrides={overrides:?})"
                ),
            );
        }
    } else {
        push(
            &mut checks,
            "game_manifest",
            BundleCheckStatus::Fail,
            "missing Contents/Resources/game.toml".to_string(),
        );
    }

    // Optional `port-acquire-manifest.json` integrity & secret-redaction audit when present
    // in either `Contents/Resources/` or `Contents/Resources/Game/`.
    let acquire_manifest_paths = [
        (
            format!("Contents/Resources/{ACQUIRE_MANIFEST_FILENAME}"),
            resources_dir.join(ACQUIRE_MANIFEST_FILENAME),
        ),
        (
            format!("Contents/Resources/Game/{ACQUIRE_MANIFEST_FILENAME}"),
            resources_dir.join("Game").join(ACQUIRE_MANIFEST_FILENAME),
        ),
    ];
    let present_manifests: Vec<&(String, PathBuf)> = acquire_manifest_paths
        .iter()
        .filter(|(_, p)| p.is_file())
        .collect();
    if !present_manifests.is_empty() {
        let mut manifest_errors: Vec<String> = Vec::new();
        let mut first_clean: Option<super::acquire_manifest::AcquireManifest> = None;
        for (rel, path) in &present_manifests {
            match load_acquire_manifest(path) {
                Ok(acq) if acq.had_unredacted_secrets => {
                    manifest_errors.push(format!(
                        "{rel} contains unredacted credentials in launch_args or launch_env"
                    ));
                }
                Ok(acq) => {
                    if first_clean.is_none() {
                        first_clean = Some(acq);
                    }
                }
                Err(e) => {
                    manifest_errors.push(format!("invalid {rel}: {e:#}"));
                }
            }
        }
        if !manifest_errors.is_empty() {
            push(
                &mut checks,
                "acquire_manifest",
                BundleCheckStatus::Fail,
                manifest_errors.join("; "),
            );
        } else if let Some(acq) = first_clean {
            let copies_note = if present_manifests.len() > 1 {
                format!(" ({} bundled copies verified)", present_manifests.len())
            } else {
                String::new()
            };
            push(
                &mut checks,
                "acquire_manifest",
                BundleCheckStatus::Pass,
                format!(
                    "schema_version={} (store={:?}, app_id={:?}, {} launch arg(s), zero unredacted secrets){copies_note}",
                    acq.schema_version,
                    acq.store,
                    acq.app_id,
                    acq.launch_args.len()
                ),
            );
        }
    }

    let game_dir = resources_dir.join("Game");
    match fs::symlink_metadata(&game_dir) {
        Ok(m) if m.file_type().is_symlink() => push(
            &mut checks,
            "game_payload",
            BundleCheckStatus::Fail,
            "Contents/Resources/Game is a symlink (all game EXEs, DLLs, and assets must be bundled inside the .app)"
                .to_string(),
        ),
        Ok(m) if m.is_dir() => push(
            &mut checks,
            "game_payload",
            BundleCheckStatus::Pass,
            "Contents/Resources/Game is a self-contained directory".to_string(),
        ),
        _ => push(
            &mut checks,
            "game_payload",
            BundleCheckStatus::Fail,
            "missing Contents/Resources/Game directory".to_string(),
        ),
    }

    // Walk Contents/ without following symlinks and fail on any symlink escaping the bundle.
    let mut escaping_symlinks = Vec::new();
    let mut stack = vec![contents.clone()];
    while let Some(dir) = stack.pop() {
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            let p = entry.path();
            if ft.is_symlink() {
                let target_ok = fs::canonicalize(&p)
                    .map(|resolved| resolved.starts_with(&canon_app))
                    .unwrap_or(false);
                if !target_ok {
                    let rel = p.strip_prefix(app_path).unwrap_or(&p);
                    let raw_target = fs::read_link(&p)
                        .map(|t| t.display().to_string())
                        .unwrap_or_else(|_| "<unreadable>".to_string());
                    escaping_symlinks.push(format!("{} -> {raw_target}", rel.display()));
                }
            } else if ft.is_dir() {
                stack.push(p);
            }
        }
    }
    if escaping_symlinks.is_empty() {
        push(
            &mut checks,
            "external_symlinks",
            BundleCheckStatus::Pass,
            "zero symlinks escaping the .app bundle".to_string(),
        );
    } else {
        push(
            &mut checks,
            "external_symlinks",
            BundleCheckStatus::Fail,
            format!(
                "{} symlink(s) escape bundle or dangle: {}",
                escaping_symlinks.len(),
                escaping_symlinks
                    .iter()
                    .take(5)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
        );
    }

    // 4. Frameworks
    let msc = frameworks_dir.join("libmetalirconverter.dylib");
    let dxilconv = frameworks_dir.join("libdxilconv.dylib");
    let moltenvk = frameworks_dir.join("libMoltenVK.dylib");
    let compiler = fs::read(resources_dir.join("launcher.json")).ok()
        .and_then(|bytes| serde_json::from_slice::<crate::launcher_metadata::LauncherMetadata>(&bytes).ok())
        .map(|meta| meta.compiler).unwrap_or_default();
    let mode = if msc.is_file() {
        "bundled-msc-local-only"
    } else if sealed {
        "sealed-no-msc"
    } else if matches!(compiler.as_str(), "msc" | "prefer-native") {
        "host-msc-opt-in"
    } else {
        "native-no-msc"
    };
    push(
        &mut checks,
        "msc_mode",
        BundleCheckStatus::Pass,
        mode.into(),
    );
    if sealed {
        let valid = !msc.exists()
            && !dxilconv.exists()
            && (!has_vulkan || moltenvk.is_file())
            && (!precompiled
                || profile
                    .as_ref()
                    .is_some_and(|b| b.moltenvk == moltenvk.is_file()));
        push(&mut checks, "frameworks", if valid { BundleCheckStatus::Pass } else { BundleCheckStatus::Fail },
            format!("precompiled app requires absent converters and declared Vulkan runtime (MSC={}, DXILConv={}, MoltenVK={})",
                msc.exists(), dxilconv.exists(), moltenvk.is_file()));
    } else if msc.is_file() {
        let mut extras = Vec::new();
        if dxilconv.is_file() {
            extras.push("libdxilconv.dylib");
        }
        if moltenvk.is_file() {
            extras.push("libMoltenVK.dylib");
        }
        push(
            &mut checks,
            "frameworks",
            BundleCheckStatus::Pass,
            format!(
                "libmetalirconverter.dylib present{}",
                if extras.is_empty() {
                    String::new()
                } else {
                    format!(" (+ {})", extras.join(", "))
                }
            ),
        );
    } else {
        push(
            &mut checks,
            "frameworks",
            BundleCheckStatus::Pass,
            if mode == "native-no-msc" {
                "built-in native shader conversion".into()
            } else {
                format!("host MSC opted in ({compiler})")
            },
        );
    }

    #[cfg(target_os = "macos")]
    match super::macho::verify(&contents) {
        Ok(count) => push(
            &mut checks,
            "macho_dylib_links",
            BundleCheckStatus::Pass,
            format!("{count} arm64 images with compatible deployment and resolved dependencies"),
        ),
        Err(e) => push(
            &mut checks,
            "macho_dylib_links",
            BundleCheckStatus::Fail,
            format!("{e:#}"),
        ),
    }
    #[cfg(not(target_os = "macos"))]
    push(
        &mut checks,
        "macho_dylib_links",
        BundleCheckStatus::Fail,
        "requires macOS inspection tools".into(),
    );

    // 6. Prewarmed AotCache & portable ShaderCache (zero host-specific `*.mtl4a` bloat)
    let aot_cache_dir = resources_dir.join("AotCache");
    let aot_native_xattrs = volume_supports_native_xattrs(&aot_cache_dir);
    let mut aot_count = 0usize;
    let mut aot_bytes = 0u64;
    if let Ok(rd) = fs::read_dir(&aot_cache_dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_file()
                && !is_appledouble_sidecar(&p, aot_native_xattrs)
                && p.extension().and_then(|s| s.to_str()) == Some("aot")
            {
                aot_count += 1;
                aot_bytes += fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
            }
        }
    }
    if let Some(expected) = expected_static {
        let verified = crate::static_aot::linked_modules(&runner_path).and_then(|count| {
            crate::static_aot::check_count(count, expected.parse().unwrap_or(0))?;
            Ok(count)
        });
        let (status, message) = match verified {
            Ok(count) => (BundleCheckStatus::Pass, format!("{count} signed ARM64 module(s) linked into port-runner")),
            Err(e) => (BundleCheckStatus::Fail, format!("static AOT verification failed: {e:#}")),
        };
        push(&mut checks, "static_aot", status, message);
    } else if aot_count > 0 {
        push(
            &mut checks,
            "aot_cache",
            BundleCheckStatus::Pass,
            format!(
                "{aot_count} prewarmed .aot module(s) ({:.1} MiB)",
                aot_bytes as f64 / (1024.0 * 1024.0)
            ),
        );
    } else if has_port_runner {
        push(
            &mut checks,
            "aot_cache",
            BundleCheckStatus::Warn,
            "no prewarmed .aot files in Contents/Resources/AotCache (first launch will JIT on demand)"
                .to_string(),
        );
    }

    let shader_scan = scan_shader_cache(&resources_dir.join("ShaderCache"), app_path);
    if shader_scan.mtl4a_files.is_empty() {
        push(
            &mut checks,
            "shader_cache_portability",
            BundleCheckStatus::Pass,
            format!(
                "zero device-specific *.mtl4a archives ({} portable shader/manifest file(s))",
                shader_scan.portable_files
            ),
        );
    } else {
        push(
            &mut checks,
            "shader_cache_portability",
            BundleCheckStatus::Fail,
            format!(
                "found {} host-specific *.mtl4a archive(s) inside bundle (remove; cold Macs rebuild from pso_manifest): {}",
                shader_scan.mtl4a_files.len(),
                shader_scan
                    .mtl4a_files
                    .iter()
                    .take(3)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        );
    }

    let bundled_pso_manifest = resources_dir.join("ShaderCache/pso/pso_manifest");
    if bundled_pso_manifest
        .join(dxil_metal::pso_manifest::RECORDS_FILE)
        .is_file()
    {
        match dxil_metal::pso_manifest::PortablePsoManifest::load(&bundled_pso_manifest) {
            Ok(m) => {
                let s = m.inspect(opts.full_rehash);
                if s.missing_blobs > 0 || s.corrupt_blobs > 0 {
                    push(
                        &mut checks,
                        "pso_manifest",
                        BundleCheckStatus::Fail,
                        format!(
                            "bundled PsoManifest has {} missing and {} corrupt blob(s) across {} unique recipe(s)",
                            s.missing_blobs, s.corrupt_blobs, s.unique_recipes
                        ),
                    );
                } else if s.unique_recipes == 0 {
                    push(
                        &mut checks,
                        "pso_manifest",
                        BundleCheckStatus::Warn,
                        "bundled PsoManifest contains 0 recipes".to_string(),
                    );
                } else {
                    push(
                        &mut checks,
                        "pso_manifest",
                        BundleCheckStatus::Pass,
                        format!(
                            "{} portable PSO recipe(s) (cs={} gfx={} gfx_icb={} mesh={} gs={} tess={} dxr={} sm13={} opengl={}, {} blobs, {:.2} MiB, digest={:032x})",
                            s.unique_recipes,
                            s.compute,
                            s.graphics,
                            s.graphics_icb,
                            s.mesh + s.mesh_icb,
                            s.geometry,
                            s.tessellation,
                            s.raytracing,
                            s.sm13,
                            s.opengl,
                            s.present_blobs,
                            s.total_blob_bytes as f64 / (1024.0 * 1024.0),
                            s.content_digest
                        ),
                    );
                }
            }
            Err(e) => push(
                &mut checks,
                "pso_manifest",
                BundleCheckStatus::Fail,
                format!("unreadable bundled PsoManifest: {e}"),
            ),
        }
    }

    // 7. Code signature verification (Mach-O `--deep --strict --ignore-resources` +
    //    `CodeDirectory` slot -3 binding + parallel SHA-256 / CDHash receipt verification)
    #[cfg(target_os = "macos")]
    let steam_ipc = {
        match verify_bundle_codesign_fast(app_path, opts.full_rehash) {
            Ok(res) if res.passed => push(
                &mut checks,
                "codesign",
                BundleCheckStatus::Pass,
                res.detail,
            ),
            Ok(res) => push(
                &mut checks,
                "codesign",
                BundleCheckStatus::Fail,
                res.detail,
            ),
            Err(e) => push(
                &mut checks,
                "codesign",
                BundleCheckStatus::Fail,
                format!("could not complete signature verification: {e:#}"),
            ),
        }

        // 7b. Entitlements & Hardened Runtime hygiene audit on `.app`, runtime binary,
        //     `dxil-metald`, and bundled dylibs.
        let runtime_bin = if has_port_runner {
            Some((&runner_path, "Contents/MacOS/port-runner"))
        } else if aw2_runner_path.is_file() {
            Some((&aw2_runner_path, "Contents/MacOS/aw2-loader"))
        } else {
            None
        };
        let steam = manifest.steam_app_id.as_deref().is_some_and(super::is_numeric_steam_app_id)
            && manifest.store.as_deref().is_none_or(|s| s.eq_ignore_ascii_case("steam"));
        let (ent_status, ent_detail, ipc) = audit_bundle_entitlements_macos(
            app_path,
            runtime_bin,
            shaderd_path.is_file().then_some(&shaderd_path),
            &frameworks_dir,
            steam,
            sealed,
        );
        push(&mut checks, "entitlements", ent_status, ent_detail);
        if ipc == "blocked_by_library_validation" {
            push(&mut checks, "steam_library_validation", BundleCheckStatus::Warn,
                "Library validation may reject Valve's steamclient.dylib. Only unsealed Steam apps support --allow-steam-ipc.".into());
        }
        push(
            &mut checks,
            "portability",
            BundleCheckStatus::Warn,
            portability(
                required,
                profile.as_ref().map(|b| {
                    format!(
                        "Apple{} {}",
                        b.gpu_family - 1000,
                        if b.native_archives().next().is_some() {
                            "(exact archives)"
                        } else {
                            "or newer"
                        }
                    )
                }),
            ),
        );
        ipc
    };

    // 7c. Zero quarantine-stripping code or scripts shipped inside the `.app` bundle.
    let quarantine_hits = scan_bundle_for_quarantine_stripping(app_path);
    if quarantine_hits.is_empty() {
        push(
            &mut checks,
            "no_quarantine_stripping",
            BundleCheckStatus::Pass,
            "zero quarantine-stripping code or scripts inside bundle".to_string(),
        );
    } else {
        push(
            &mut checks,
            "no_quarantine_stripping",
            BundleCheckStatus::Fail,
            format!(
                "found forbidden quarantine-stripping reference(s) in: {}",
                quarantine_hits.join("; ")
            ),
        );
    }

    // 8. Live `env_clear()` cold-launch checks
    let signed = checks
        .iter()
        .any(|c| c.name == "codesign" && c.status == BundleCheckStatus::Pass);
    let runnable = signed && !checks.iter().any(|c| c.status == BundleCheckStatus::Fail);
    if !sealed && runnable {
        if has_port_runner {
            match probe_runner(&runner_path, &manifest_path) {
                Ok(()) => push(
                    &mut checks,
                    "cold_runner",
                    BundleCheckStatus::Pass,
                    "port-runner --knobs --json loaded the bundled manifest".into(),
                ),
                Err(e) => push(
                    &mut checks,
                    "cold_runner",
                    BundleCheckStatus::Fail,
                    format!("{e:#}"),
                ),
            }
        }
        if msc.is_file() || mode == "native-no-msc" {
            let policy = if msc.is_file() && compiler.is_empty() {
                "msc"
            } else if compiler.is_empty() {
                "native"
            } else {
                &compiler
            };
            match probe_shader_helper(&shaderd_path, policy) {
                Ok(version) => push(
                    &mut checks,
                    "cold_dxil_metald",
                    BundleCheckStatus::Pass,
                    version,
                ),
                Err(e) => push(
                    &mut checks,
                    "cold_dxil_metald",
                    BundleCheckStatus::Fail,
                    format!("{e:#}"),
                ),
            }
        }
    }

    if has_vulkan {
        // Do not execute a damaged app to learn whether its contents match.
        if !signed {
            push(
                &mut checks,
                "vulkan_startup",
                BundleCheckStatus::Fail,
                "a verified app signature is required to run the launcher".into(),
            );
        }
        if checks.iter().any(|c| c.status == BundleCheckStatus::Fail) {
            return Ok(BundleVerifyReport {
                steam_ipc,
                app_path: app_path.to_owned(),
                gpu_family,
                checks,
            });
        }
        let (Some(package), Some(launcher)) = (vulkan.as_ref(), launcher_path.as_deref()) else {
            anyhow::bail!("missing Vulkan package or launcher");
        };
        match super::vulkan::verify_launch(launcher, package) {
            Ok(detail) => push(
                &mut checks,
                "vulkan_startup",
                BundleCheckStatus::Pass,
                detail,
            ),
            Err(e) => {
                push(
                    &mut checks,
                    "vulkan_startup",
                    BundleCheckStatus::Fail,
                    format!("{e:#}"),
                );
                return Ok(BundleVerifyReport {
                    steam_ipc,
                    app_path: app_path.to_owned(),
                    gpu_family,
                    checks,
                });
            }
        }
    }
    if let Some(ref launcher) = launcher_path {
        if runnable && launcher.parent() == Some(&macos_dir) && is_macho_file(launcher) {
            match Command::new(launcher)
                .arg("--aot-info")
                .env_clear()
                .output()
            {
                Ok(out) if out.status.success() => {
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    let msc_ok = stdout.contains("Bundled Metal IR Conv  : true");
                    let helper_ok = stdout.contains("Bundled Shader Helper  : true");
                    if sealed {
                        let pin = stdout
                            .lines()
                            .find_map(|l| l.trim().strip_prefix("Vulkan Package         : "));
                        let d3d_ok = profile.as_ref().map_or(
                            !precompiled && !stdout.contains("Shader Namespace       : "),
                            |b| {
                                // Original v1 launchers only printed the namespace.
                                let policy = stdout.lines().find_map(|l| {
                                    l.trim().strip_prefix("Shader Compiler        : ")
                                });
                                let matches_policy = policy.map_or(
                                    b.policy() == dxil_metal::CompilerPolicy::Msc,
                                    |s| s == b.policy().as_str(),
                                );
                                let expected = format!("Shader Namespace       : {}", b.namespace);
                                matches_policy && stdout.lines().any(|l| l.trim() == expected)
                            },
                        );
                        let valid = !msc_ok
                            && !helper_ok
                            && stdout.contains("Shader Mode            : precompiled")
                            && pin == vulkan.as_ref().map(|p| p.id.as_str())
                            && d3d_ok;
                        push(
                            &mut checks,
                            "cold_launcher_info",
                            if valid {
                                BundleCheckStatus::Pass
                            } else {
                                BundleCheckStatus::Fail
                            },
                            if valid {
                                "launcher pins the verified shader inventories".to_owned()
                            } else {
                                format!("launcher disagrees with precompiled profile: {}", stdout.trim())
                            },
                        );
                    } else if helper_ok
                        && stdout.lines().any(|line| {
                            line.trim() == format!("Bundled Metal IR Conv  : {}", msc.is_file())
                        })
                    {
                        push(
                            &mut checks,
                            "cold_launcher_info",
                            BundleCheckStatus::Pass,
                            format!("env_clear() --aot-info verified bundled helper and {mode}"),
                        );
                    } else {
                        push(
                            &mut checks,
                            "cold_launcher_info",
                            BundleCheckStatus::Fail,
                            format!(
                                "--aot-info reported missing runtime components:\n{}",
                                stdout.trim()
                            ),
                        );
                    }
                }
                Ok(out) => push(
                    &mut checks,
                    "cold_launcher_info",
                    BundleCheckStatus::Fail,
                    format!(
                        "env_clear() --aot-info failed (status {}): {}",
                        out.status,
                        String::from_utf8_lossy(&out.stderr).trim()
                    ),
                ),
                Err(e) => push(
                    &mut checks,
                    "cold_launcher_info",
                    BundleCheckStatus::Fail,
                    format!("failed to exec launcher: {e}"),
                ),
            }
        }
    }

    Ok(BundleVerifyReport {
        steam_ipc,
        app_path: app_path.to_path_buf(),
        gpu_family,
        checks,
    })
}

/// Format a [`BundleVerifyReport`] for CLI display.
pub fn format_bundle_verify_report(report: &BundleVerifyReport) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "=== Portable .app Bundle Verification: {} ===\n",
        report.app_path.display()
    ));
    out.push_str(&format!("  Steam IPC: {}\n", report.steam_ipc));
    for c in &report.checks {
        let tag = match c.status {
            BundleCheckStatus::Pass => "PASS",
            BundleCheckStatus::Warn => "WARN",
            BundleCheckStatus::Fail => "FAIL",
        };
        out.push_str(&format!("  [{tag}] {:26} {}\n", c.name, c.detail));
    }
    let verdict = if report.passed() {
        format!(
            "LOCAL BUNDLE CHECKS PASSED ({} checks, {} warning(s))",
            report.checks.len(),
            report.warn_count()
        )
    } else {
        format!(
            "NOT PORTABLE ({} failure(s), {} warning(s))",
            report.fail_count(),
            report.warn_count()
        )
    };
    out.push_str(&format!("Result: {verdict}\n"));
    out
}

/// Broad or unused macOS TCC privacy usage-description keys that universal game bundles
/// must never declare.
const FORBIDDEN_PLIST_PRIVACY_KEYS: &[&str] = &[
    "NSSystemAdministrationUsageDescription",
    "NSAppleEventsUsageDescription",
    "NSAppDataUsageDescription",
    "NSCameraUsageDescription",
    "NSMicrophoneUsageDescription",
    "NSDocumentsFolderUsageDescription",
    "NSDesktopFolderUsageDescription",
    "NSDownloadsFolderUsageDescription",
    "NSContactsUsageDescription",
    "NSCalendarsUsageDescription",
    "NSRemindersUsageDescription",
    "NSPhotoLibraryUsageDescription",
    "NSLocationUsageDescription",
    "NSLocationAlwaysUsageDescription",
    "NSLocationWhenInUseUsageDescription",
    "NSLocationAlwaysAndWhenInUseUsageDescription",
];

/// Extract all `<key>...</key>` names from an XML property list.
pub(crate) fn extract_plist_keys(plist_xml: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let mut rest = plist_xml;
    while let Some(start) = rest.find("<key>") {
        let after = &rest[start + "<key>".len()..];
        let Some(end) = after.find("</key>") else {
            break;
        };
        keys.push(after[..end].trim().to_string());
        rest = &after[end + "</key>".len()..];
    }
    keys
}

/// Extract the `<string>...</string>` value immediately following `<key>{key}</key>`
/// (without skipping across sibling XML tags).
fn extract_immediate_plist_string(plist_xml: &str, key: &str) -> Option<String> {
    let needle = format!("<key>{key}</key>");
    let pos = plist_xml.find(&needle)?;
    let after_key = plist_xml[pos + needle.len()..].trim_start();
    let after_open = after_key.strip_prefix("<string>")?;
    let end = after_open.find("</string>")?;
    Some(after_open[..end].trim().to_string())
}

/// Audit an `Info.plist` for macOS privacy usage-description hygiene:
/// - requires a real, non-placeholder `NSRemovableVolumesUsageDescription`
/// - forbids broad or unused privacy keys (AppleEvents, Camera, Microphone, Documents, etc.)
pub(crate) fn audit_info_plist_privacy_keys(plist_xml: &str) -> Vec<String> {
    let mut issues = Vec::new();
    match extract_immediate_plist_string(plist_xml, "NSRemovableVolumesUsageDescription") {
        None => issues.push("missing NSRemovableVolumesUsageDescription in Contents/Info.plist".to_string()),
        Some(desc) => {
            let trimmed = desc.trim();
            let lower = trimmed.to_ascii_lowercase();
            let is_placeholder = trimmed.len() < 12
                || matches!(
                    lower.as_str(),
                    "todo" | "tbd" | "fixme" | "placeholder" | "example" | "..."
                )
                || lower.starts_with("todo:")
                || lower.contains("placeholder");
            if is_placeholder {
                issues.push(format!(
                    "NSRemovableVolumesUsageDescription is empty or placeholder ({trimmed:?})"
                ));
            }
        }
    }

    let keys = extract_plist_keys(plist_xml);
    let mut forbidden_found: Vec<String> = keys
        .into_iter()
        .filter(|k| FORBIDDEN_PLIST_PRIVACY_KEYS.contains(&k.as_str()))
        .collect();
    forbidden_found.sort();
    forbidden_found.dedup();
    if !forbidden_found.is_empty() {
        issues.push(format!(
            "forbidden broad/unused privacy plist key(s): {}",
            forbidden_found.join(", ")
        ));
    }
    issues
}

#[cfg(any(target_os = "macos", test))]
/// Parsed signature metadata from `codesign -dvv <target>` stderr.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct CodesignMetadata {
    pub is_ad_hoc: bool,
    pub authority: Option<String>,
    pub team_identifier: Option<String>,
    pub hardened_runtime: bool,
    pub has_timestamp: bool,
}

#[cfg(any(target_os = "macos", test))]
/// Parse signature mode, authority, Hardened Runtime flag, and timestamp from `codesign -dvv` stderr.
pub(crate) fn parse_codesign_metadata(stderr: &str) -> CodesignMetadata {
    let mut meta = CodesignMetadata::default();
    for raw in stderr.lines() {
        let line = raw.trim();
        if let Some(rest) = line.strip_prefix("Signature=") {
            if rest.trim().eq_ignore_ascii_case("adhoc") {
                meta.is_ad_hoc = true;
            }
        } else if let Some(rest) = line.strip_prefix("Authority=") {
            if meta.authority.is_none() {
                let val = rest.trim();
                if !val.is_empty() {
                    meta.authority = Some(val.to_string());
                }
            }
        } else if let Some(rest) = line.strip_prefix("TeamIdentifier=") {
            let val = rest.trim();
            if !val.is_empty() && !val.eq_ignore_ascii_case("not set") {
                meta.team_identifier = Some(val.to_string());
            }
        } else if let Some(rest) = line.strip_prefix("Timestamp=") {
            if !rest.trim().is_empty() && !rest.trim().eq_ignore_ascii_case("none") {
                meta.has_timestamp = true;
            }
        } else if line.starts_with("CodeDirectory ") {
            if let Some(flags_pos) = line.find("flags=") {
                let after = &line[flags_pos + "flags=".len()..];
                if let (Some(lp), Some(rp)) = (after.find('('), after.find(')')) {
                    if rp > lp {
                        for tok in after[lp + 1..rp].split(',') {
                            let t = tok.trim();
                            if t == "runtime" {
                                meta.hardened_runtime = true;
                            } else if t == "adhoc" {
                                meta.is_ad_hoc = true;
                            }
                        }
                    }
                }
            }
        }
    }
    if meta.authority.is_none() && !meta.is_ad_hoc {
        meta.is_ad_hoc = true;
    }
    meta
}

#[cfg(any(target_os = "macos", test))]
/// Extract granted entitlement keys from XML emitted by `codesign -d --entitlements :-`.
/// Keys explicitly set to `<false/>` are ignored.
pub(crate) fn parse_entitlement_keys(xml: &str) -> Vec<String> {
    let mut granted = Vec::new();
    let mut rest = xml;
    while let Some(k_start) = rest.find("<key>") {
        let after_key = &rest[k_start + "<key>".len()..];
        let Some(k_end) = after_key.find("</key>") else {
            break;
        };
        let key = after_key[..k_end].trim().to_string();
        let after_val_ws = after_key[k_end + "</key>".len()..].trim_start();
        let is_false = after_val_ws.starts_with("<false/>") || after_val_ws.starts_with("<false />");
        if !key.is_empty() && !is_false {
            granted.push(key);
        }
        rest = after_val_ws;
    }
    granted
}

#[cfg(any(target_os = "macos", test))]
const FORBIDDEN_ENTITLEMENTS_EXACT: &[&str] = &[
    "com.apple.security.cs.disable-library-validation",
    "com.apple.security.cs.allow-dyld-environment-variables",
    "com.apple.security.cs.allow-unsigned-executable-memory",
    "com.apple.security.cs.debugger",
    "com.apple.security.automation.apple-events",
    "com.apple.security.device.camera",
    "com.apple.security.device.microphone",
    "com.apple.security.device.audio-input",
    "com.apple.security.files.all",
    "com.apple.private.app-sandbox.unquarantine",
    "com.apple.security.private.app-sandbox.unquarantine",
];

#[cfg(any(target_os = "macos", test))]
const FORBIDDEN_ENTITLEMENT_PREFIXES: &[&str] = &[
    "com.apple.security.personal-information.",
    "com.apple.security.temporary-exception.",
    "com.apple.private.tcc.",
    "com.apple.security.private.tcc.",
];

#[cfg(any(target_os = "macos", test))]
const ALLOW_JIT_ENTITLEMENT: &str = "com.apple.security.cs.allow-jit";

#[cfg(any(target_os = "macos", test))]
fn is_forbidden_entitlement(key: &str) -> bool {
    FORBIDDEN_ENTITLEMENTS_EXACT.contains(&key)
        || FORBIDDEN_ENTITLEMENT_PREFIXES
            .iter()
            .any(|pfx| key.starts_with(pfx))
}

#[cfg(any(target_os = "macos", test))]
/// Validate a single signed target's entitlements and Hardened Runtime consistency.
pub(crate) fn validate_target_entitlements(
    label: &str,
    is_executable: bool,
    require_allow_jit: bool,
    forbid_all_entitlements: bool,
    meta: &CodesignMetadata,
    granted_keys: &[String],
) -> Vec<String> {
    let mut issues = Vec::new();
    for key in granted_keys {
        if is_forbidden_entitlement(key) {
            issues.push(format!("{label}: forbidden entitlement {key}"));
        }
    }
    if forbid_all_entitlements {
        let non_forbidden: Vec<&String> = granted_keys
            .iter()
            .filter(|k| !is_forbidden_entitlement(k))
            .collect();
        if !non_forbidden.is_empty() {
            issues.push(format!(
                "{label}: unexpected entitlement(s) on helper/library ({})",
                non_forbidden
                    .into_iter()
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            ));
        }
    } else if require_allow_jit {
        if !granted_keys.iter().any(|k| k == ALLOW_JIT_ENTITLEMENT) {
            issues.push(format!(
                "{label}: missing required {ALLOW_JIT_ENTITLEMENT} entitlement"
            ));
        }
        let unexpected: Vec<&str> = granted_keys
            .iter()
            .map(String::as_str)
            .filter(|k| *k != ALLOW_JIT_ENTITLEMENT && !is_forbidden_entitlement(k))
            .collect();
        if !unexpected.is_empty() {
            issues.push(format!(
                "{label}: unexpected non-minimal entitlement(s): {}",
                unexpected.join(", ")
            ));
        }
    }

    if is_executable {
        if !meta.is_ad_hoc && !meta.hardened_runtime {
            issues.push(format!(
                "{label}: signed with certificate ({}) without Hardened Runtime (--options runtime)",
                meta.authority.as_deref().unwrap_or("unknown")
            ));
        }
        if meta.is_ad_hoc && meta.hardened_runtime {
            issues.push(format!(
                "{label}: ad-hoc signature has Hardened Runtime (--options runtime) enabled, which breaks dlopen of bundled dylibs under Library Validation"
            ));
        }
    }
    issues
}

#[cfg(target_os = "macos")]
fn inspect_target_codesign(path: &Path) -> Result<(CodesignMetadata, Vec<String>), String> {
    let meta_out = Command::new("codesign")
        .args(["-dvv", &path.to_string_lossy()])
        .output()
        .map_err(|e| format!("failed to run codesign -dvv: {e}"))?;
    if !meta_out.status.success() {
        return Err(format!(
            "unsigned or invalid signature ({})",
            String::from_utf8_lossy(&meta_out.stderr).trim()
        ));
    }
    let meta = parse_codesign_metadata(&String::from_utf8_lossy(&meta_out.stderr));

    let ent_out = Command::new("codesign")
        .args(["-d", "--entitlements", ":-", &path.to_string_lossy()])
        .output()
        .map_err(|e| format!("failed to run codesign -d --entitlements: {e}"))?;
    if !ent_out.status.success() {
        return Err(format!(
            "codesign -d --entitlements failed ({})",
            String::from_utf8_lossy(&ent_out.stderr).trim()
        ));
    }
    let ent_xml = String::from_utf8_lossy(&ent_out.stdout);
    let granted = parse_entitlement_keys(&ent_xml);
    Ok((meta, granted))
}

#[cfg(target_os = "macos")]
fn ipc_status(steam: bool, adhoc: bool, exception: bool) -> &'static str {
    if !steam { "not_applicable" }
    else if adhoc { "adhoc" }
    else if exception { "allowed" }
    else { "blocked_by_library_validation" }
}

#[cfg(target_os = "macos")]
fn audit_bundle_entitlements_macos(
    app_path: &Path,
    runtime_bin: Option<(&PathBuf, &str)>,
    shaderd_path: Option<&PathBuf>,
    frameworks_dir: &Path,
    steam: bool,
    sealed: bool,
) -> (BundleCheckStatus, String, &'static str) {
    let mut ipc = "not_applicable";
    let mut exception = false;
    let mut issues = Vec::new();
    let mut app_meta: Option<CodesignMetadata> = None;

    match inspect_target_codesign(app_path) {
        Ok((meta, granted)) => {
            issues.extend(validate_target_entitlements(
                "bundle",
                true,
                true,
                false,
                &meta,
                &granted,
            ));
            app_meta = Some(meta);
        }
        Err(e) => issues.push(format!("bundle: {e}")),
    }

    if let Some((bin, label)) = runtime_bin {
        if is_macho_file(bin) {
            match inspect_target_codesign(bin) {
                Ok((meta, mut granted)) => {
                    if steam && !sealed && label == "Contents/MacOS/port-runner" {
                        exception = granted.iter().any(|k| k == crate::bundle_common::LIBRARY_VALIDATION_EXCEPTION);
                        granted.retain(|k| k != crate::bundle_common::LIBRARY_VALIDATION_EXCEPTION);
                    }
                    ipc = ipc_status(steam, meta.is_ad_hoc, exception);
                    issues.extend(validate_target_entitlements(
                        label,
                        true,
                        true,
                        false,
                        &meta,
                        &granted,
                    ));
                }
                Err(e) => issues.push(format!("{label}: {e}")),
            }
        }
    }

    if let Some(shaderd) = shaderd_path {
        if is_macho_file(shaderd) {
            match inspect_target_codesign(shaderd) {
                Ok((meta, granted)) => {
                    issues.extend(validate_target_entitlements(
                        "Contents/MacOS/dxil-metald",
                        true,
                        false,
                        true,
                        &meta,
                        &granted,
                    ));
                }
                Err(e) => issues.push(format!("Contents/MacOS/dxil-metald: {e}")),
            }
        }
    }

    let macos_dir = app_path.join("Contents/MacOS");
    let skip_macos_names: Vec<std::ffi::OsString> = [
        runtime_bin.and_then(|(b, _)| b.file_name().map(|n| n.to_os_string())),
        shaderd_path.and_then(|s| s.file_name().map(|n| n.to_os_string())),
        extract_plist_string(
            &fs::read_to_string(app_path.join("Contents/Info.plist")).unwrap_or_default(),
            "CFBundleExecutable",
        )
        .map(std::ffi::OsString::from),
    ]
    .into_iter()
    .flatten()
    .collect();
    if let Ok(rd) = fs::read_dir(&macos_dir) {
        let mut entries: Vec<fs::DirEntry> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if !ft.is_file() || skip_macos_names.contains(&entry.file_name()) {
                continue;
            }
            let p = entry.path();
            if is_macho_file(&p) {
                let rel = p
                    .strip_prefix(app_path)
                    .unwrap_or(&p)
                    .display()
                    .to_string();
                match inspect_target_codesign(&p) {
                    Ok((meta, granted)) => {
                        issues.extend(validate_target_entitlements(
                            &rel,
                            true,
                            false,
                            false,
                            &meta,
                            &granted,
                        ));
                    }
                    Err(e) => issues.push(format!("{rel}: {e}")),
                }
            }
        }
    }

    if let Ok(rd) = fs::read_dir(frameworks_dir) {
        let mut entries: Vec<fs::DirEntry> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if !ft.is_file() {
                continue;
            }
            let p = entry.path();
            if is_macho_file(&p) {
                let rel = p
                    .strip_prefix(app_path)
                    .unwrap_or(&p)
                    .display()
                    .to_string();
                match inspect_target_codesign(&p) {
                    Ok((meta, granted)) => {
                        issues.extend(validate_target_entitlements(
                            &rel,
                            false,
                            false,
                            true,
                            &meta,
                            &granted,
                        ));
                    }
                    Err(e) => issues.push(format!("{rel}: {e}")),
                }
            }
        }
    }

    if !issues.is_empty() {
        return (BundleCheckStatus::Fail, issues.join("; "), ipc);
    }

    let mode_desc = match app_meta {
        Some(ref m) if !m.is_ad_hoc => {
            let ts = if m.has_timestamp { "+ timestamp" } else { "no timestamp" };
            format!(
                "signed ({}, Hardened Runtime, {ts})",
                m.authority.as_deref().unwrap_or("certificate")
            )
        }
        _ => "ad-hoc signed (first launch on another Mac: System Settings -> Privacy & Security -> Open Anyway)".to_string(),
    };
    (
        BundleCheckStatus::Pass,
        format!("allow-jit, Steam runner library validation exception={exception}, zero helper/dylib entitlements; {mode_desc}"),
        ipc,
    )
}

fn contains_ascii_case_insensitive(haystack: &[u8], needle_lower: &[u8]) -> bool {
    if needle_lower.is_empty() || haystack.len() < needle_lower.len() {
        return false;
    }
    haystack
        .windows(needle_lower.len())
        .any(|w| w.iter().zip(needle_lower).all(|(&b, &n)| b.to_ascii_lowercase() == n))
}

fn quarantine_xattr_needle() -> Vec<u8> {
    // Constructed piecewise so this verifier binary does not embed the contiguous
    // attribute name string itself.
    [b"com.apple.".as_slice(), b"quarantine".as_slice()].concat()
}

/// Scan bundle executables, launcher sources, and scripts (skipping large read-only game,
/// AOT, shader, and symbol payloads) for any quarantine-stripping references.
pub(crate) fn scan_bundle_for_quarantine_stripping(app_path: &Path) -> Vec<String> {
    let mut hits = Vec::new();
    let needle = quarantine_xattr_needle();
    let contents = app_path.join("Contents");
    let skip_dirs = [
        contents.join("Resources/Game"),
        contents.join("Resources/AotCache"),
        contents.join("Resources/ShaderCache"),
        contents.join("Resources/symbols"),
        contents.join("_CodeSignature"),
        contents.join("Frameworks"),
    ];

    let mut stack = vec![contents];
    while let Some(dir) = stack.pop() {
        if skip_dirs.iter().any(|s| dir == *s) {
            continue;
        }
        let Ok(rd) = fs::read_dir(&dir) else {
            continue;
        };
        let mut entries: Vec<fs::DirEntry> = rd.flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let p = entry.path();
            if ft.is_dir() {
                stack.push(p);
                continue;
            }
            if !ft.is_file() {
                continue;
            }
            // Skip oversized non-MacOS data blobs (e.g. .icns or packaged assets), while always
            // inspecting everything inside Contents/MacOS/ and Contents/Resources/AOT/.
            let in_macos = p.starts_with(app_path.join("Contents/MacOS"));
            let file_len = fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
            if !in_macos && file_len > 4 * 1024 * 1024 {
                continue;
            }
            let Ok(bytes) = fs::read(&p) else {
                continue;
            };
            let rel = p
                .strip_prefix(app_path)
                .unwrap_or(&p)
                .display()
                .to_string();
            if contains_ascii_case_insensitive(&bytes, &needle) {
                hits.push(format!("{rel} (references quarantine xattr)"));
                continue;
            }
            // For UTF-8 text scripts / launcher source files, also flag `xattr -c` / `xattr -d`
            // commands that strip extended attributes.
            if !is_macho_file(&p) {
                if let Ok(text) = std::str::from_utf8(&bytes) {
                    let lower = text.to_ascii_lowercase();
                    if (lower.contains("xattr")
                        && (lower.contains(" -d")
                            || lower.contains(" -dr")
                            || lower.contains(" -rd")
                            || lower.contains(" -c")
                            || lower.contains(" -cr")
                            || lower.contains(" -rc")
                            || lower.contains("\"-d\"")
                            || lower.contains("\"-dr\"")
                            || lower.contains("\"-rd\"")
                            || lower.contains("\"-c\"")
                            || lower.contains("\"-cr\"")
                            || lower.contains("\"-rc\"")))
                        || lower.contains("removexattr")
                    {
                        hits.push(format!("{rel} (invokes xattr deletion/clearing)"));
                    }
                }
            }
        }
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_success_does_not_claim_cross_gpu_or_distribution_readiness() {
        let report = BundleVerifyReport {
            steam_ipc: "not_applicable",
            app_path: "Local.app".into(),
            gpu_family: Some(dxil_metal::GpuFamily::Apple9),
            checks: vec![
                BundleCheck {
                    name: "signing".into(),
                    status: BundleCheckStatus::Pass,
                    detail: "ad-hoc".into(),
                },
                BundleCheck {
                    name: "portability".into(),
                    status: BundleCheckStatus::Warn,
                    detail: portability("27.0.0", Some("Apple9".into())),
                },
            ],
        };
        let text = format_bundle_verify_report(&report);
        for message in [
            "ad-hoc",
            "Notarization not verified",
            "macOS 27.0.0",
            "family Apple9",
        ] {
            assert!(text.contains(message));
        }
        assert!(!text.contains("READY FOR SSD"));
    }
}

#[cfg(all(test, target_os = "macos"))]
#[test]
fn steam_ipc_signing_policy() {
    use crate::bundle_common::{runner_entitlements, LIBRARY_VALIDATION_EXCEPTION};
    use super::macos_bundle::validate_steam_ipc;
    assert!(!runner_entitlements(false).contains(LIBRARY_VALIDATION_EXCEPTION));
    assert!(parse_entitlement_keys(&runner_entitlements(true)).iter().any(|k| k == LIBRARY_VALIDATION_EXCEPTION));
    assert!(validate_steam_ipc(false, false).is_err());
    assert!(validate_steam_ipc(true, true).is_err());
    assert!(validate_steam_ipc(true, false).is_ok());
    assert_eq!(ipc_status(true, false, true), "allowed");
    assert_eq!(ipc_status(true, false, false), "blocked_by_library_validation");
    assert_eq!(ipc_status(true, true, false), "adhoc");
    assert_eq!(ipc_status(false, false, false), "not_applicable");
}
