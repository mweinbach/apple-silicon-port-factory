//! One-command iOS / iPadOS `.app` and `.ipa` packager & verifier (Milestone #3).
//!
//! Assembles any Windows x86-64 game or executable into a self-contained Apple Silicon
//! iOS / iOS Simulator app bundle (`<App>.app`) or sideloadable/TestFlight archive
//! (`<App>.ipa`) with zero `MAP_JIT` dependencies:
//!
//! 1. Builds (or reuses) `libport_loader.a` for `aarch64-apple-ios` or `aarch64-apple-ios-sim`.
//! 2. Runs `port-runner --emit-static-o` to offline-compile the target PE and its mapped
//!    non-builtin DLLs into Apple-signed ARM64 Mach-O `.aot.o` objects (Milestone #2).
//! 3. Compiles `ios/PortHost/{PortHostApp,MetalSurfaceView}.swift` and links all `.aot.o`
//!    objects + `libport_loader.a` with `-Xlinker -dead_strip` into the flat iOS executable.
//! 4. Stages the flat iOS bundle layout (`Info.plist`, `PkgInfo`, `game.toml`, `Game/`,
//!    portable Tier-1 `ShaderCache/`, optional `embedded.mobileprovision`), code-signs the
//!    bundle, optionally zips `Payload/<App>.app` into `.ipa`, and optionally emits an
//!    XcodeGen `project.yml` spec for GUI signing/deployment in Xcode.
//! 5. Verifies any `.app` or `.ipa` bundle (`verify_ios_bundle`) for ARM64 iOS Mach-O
//!    platform tags, embedded static AOT modules, zero macOS framework leaks, zero host-specific
//!    `*.mtl4a` shader cache bloat, valid `game.toml`, and valid code signature.

pub mod capture;
pub mod device;
mod shaders;
pub mod signing;
#[cfg(target_os = "macos")]
mod vulkan;
#[cfg(target_os = "macos")]
pub(crate) use vulkan::probe_moltenvk;
#[cfg(not(target_os = "macos"))]
pub(crate) fn probe_moltenvk(_: &std::path::Path) -> anyhow::Result<()> {
    anyhow::bail!("iOS MoltenVK inspection requires macOS")
}

use crate::bundle_common::{
    build_release_binary, cargo_target_dir, clone_or_copy, codesign_verify_deep_strict,
    copy_dir_recursive, extract_plist_string, otool_linked_libs, publish_app, scan_shader_cache,
    TempDirGuard,
};

use crate::steam_library::build_plan::{BuildInput, BuildPlan};
use crate::storage_opt::{
    optimize_game_assets, parse_manifest_storage_config, StorageOptOptions, StorageOptReport,
};
use anyhow::{bail, ensure, Context, Result};
use dxil_metal::precompiled;
use port_manifest::GameManifest;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Target iOS Mach-O platform for bundle compilation and linking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IosTarget {
    /// Physical iPhone / iPad (`aarch64-apple-ios`, `iphoneos` SDK, Mach-O `PLATFORM_IOS = 2`).
    Device,
    /// Apple Silicon iOS Simulator (`aarch64-apple-ios-sim`, `iphonesimulator` SDK, Mach-O `PLATFORM_IOSSIMULATOR = 7`).
    Simulator,
}

impl IosTarget {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "device" | "ios" | "iphoneos" | "ipad" | "ipados" => Some(Self::Device),
            "sim" | "simulator" | "ios-sim" | "iossim" | "iphonesimulator" => Some(Self::Simulator),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Device => "device",
            Self::Simulator => "sim",
        }
    }

    pub fn rust_target(self) -> &'static str {
        match self {
            Self::Device => "aarch64-apple-ios",
            Self::Simulator => "aarch64-apple-ios-sim",
        }
    }

    pub fn sdk_name(self) -> &'static str {
        match self {
            Self::Device => "iphoneos",
            Self::Simulator => "iphonesimulator",
        }
    }

    pub fn static_macho_platform(self) -> &'static str {
        match self {
            Self::Device => "ios",
            Self::Simulator => "ios-sim",
        }
    }

    pub fn swift_triple(self, deployment_target: &str) -> String {
        match self {
            Self::Device => format!("arm64-apple-ios{deployment_target}"),
            Self::Simulator => format!("arm64-apple-ios{deployment_target}-simulator"),
        }
    }

    pub fn expected_macho_platform_id(self) -> u32 {
        match self {
            Self::Device => 2,    // PLATFORM_IOS
            Self::Simulator => 7, // PLATFORM_IOSSIMULATOR
        }
    }

    pub fn dt_platform_name(self) -> &'static str {
        match self {
            Self::Device => "iphoneos",
            Self::Simulator => "iphonesimulator",
        }
    }
}

/// Options for packaging a Windows x86-64 game/PE into an iOS `.app` or `.ipa`.
#[derive(Debug, Clone)]
pub struct IosBundleOptions {
    pub workspace_root: PathBuf,
    pub staticlib: Option<PathBuf>,
    /// Input Windows `.exe`, game directory, or `game.toml` manifest.
    pub source: PathBuf,
    /// Optional executable filename inside the game directory (required only when `source` is
    /// a directory without a `game.toml` declaring `exe`).
    pub exe_override: Option<String>,
    /// Optional declarative `game.toml` manifest to bundle and use for overrides.
    pub manifest_override: Option<PathBuf>,
    /// Display title override (default: derived from `game.toml` or `.exe` stem).
    pub title_override: Option<String>,
    /// Bundle identifier override (default: `com.portfactory.<sanitized_id>`).
    pub bundle_id: Option<String>,
    pub target: IosTarget,
    /// Output `.app` directory or `.ipa` archive path.
    pub out_path: PathBuf,
    /// Build the release profile unless --debug was requested.
    pub release: bool,
    pub team: Option<String>,
    pub device: Option<String>,
    pub memory_entitlements: bool,
    pub allow_adhoc: bool,
    /// Minimum iOS deployment target (default: `"26.0"`).
    pub deployment_target: String,
    /// Offline-compile mapped PEs into signed static ARM64 `.aot.o` objects and link them (default: `true`).
    pub emit_static_aot: bool,
    /// Cap discovered PE function roots per module during static AOT compilation (0 = all).
    pub aot_max_funcs: usize,
    /// Optional additional `.aot.o` object files to link directly into the iOS executable.
    pub extra_aot_objs: Vec<PathBuf>,
    /// Allow the isolated native shader prewarm (default: true).
    pub precompile_shaders: bool,
    pub gpu_family: Option<dxil_metal::GpuFamily>,
    pub moltenvk: Option<PathBuf>,
    /// Replay a captured records.aw2m for this iOS target using strict native compilation.
    pub shader_manifest: Option<PathBuf>,
    /// Portable recipes whose complete stage set can be checked offline.
    pub pso_manifest: Option<PathBuf>,
    /// Optional sealed shader cache for the exact platform and deployment.
    pub bundle_shader_cache_from: Option<PathBuf>,
    /// Optional `codesign` identity (default: `"-"` ad-hoc; pass an Apple Development /
    /// Distribution identity for real device sideloading/TestFlight).
    pub codesign_identity: Option<String>,
    /// Optional `.mobileprovision` file copied to `<App>.app/embedded.mobileprovision`.
    pub provisioning_profile: Option<PathBuf>,
    /// When `true`, also emit a ready-to-open XcodeGen `project.yml` next to `out_path`.
    pub emit_xcodegen_spec: bool,
    /// Optional generalized storage optimization pass applied while staging game assets
    /// directly inside `<App>.app/Game/` (`--optimize-storage lossless|high|compact`,
    /// `--hevc-videos`, `--max-tex-dim`, etc.).
    pub storage_opt: Option<StorageOptOptions>,
}

impl IosBundleOptions {
    pub fn new(workspace_root: PathBuf, source: PathBuf, out_path: PathBuf) -> Self {
        Self {
            workspace_root,
            staticlib: None,
            source,
            exe_override: None,
            manifest_override: None,
            title_override: None,
            bundle_id: None,
            target: IosTarget::Device,
            out_path,
            release: true,
            team: None,
            device: None,
            memory_entitlements: false,
            allow_adhoc: false,
            deployment_target: "26.0".to_string(),
            emit_static_aot: true,
            aot_max_funcs: 0,
            extra_aot_objs: Vec::new(),
            precompile_shaders: true,
            gpu_family: None,
            moltenvk: crate::runtime_sdk::env_path("PORT_IOS_MOLTENVK"),
            shader_manifest: None,
            pso_manifest: None,
            bundle_shader_cache_from: None,
            codesign_identity: None,
            provisioning_profile: None,
            emit_xcodegen_spec: false,
            storage_opt: None,
        }
    }
}

/// Summary returned by [`build_ios_bundle`].
#[derive(Debug, Clone)]
pub struct IosBundleReport {
    pub title: String,
    pub bundle_id: String,
    pub executable_name: String,
    pub target: IosTarget,
    pub output_path: PathBuf,
    pub is_ipa: bool,
    pub primary_exe_rel: String,
    pub static_aot_objects: Vec<PathBuf>,
    pub shaders_bundled: usize,
    pub signed: bool,
    pub xcodegen_spec_path: Option<PathBuf>,
    pub storage_opt_report: Option<StorageOptReport>,
    pub verify: IosBundleVerifyReport,
}

/// Verification report returned by [`verify_ios_bundle`].
#[derive(Debug, Clone)]
pub struct IosBundleVerifyReport {
    pub bundle_path: PathBuf,
    pub is_ipa: bool,
    pub bundle_id: String,
    pub executable_name: String,
    pub macho_arch: String,
    pub macho_platform_id: u32,
    pub macho_platform_name: String,
    pub static_aot_modules: usize,
    pub has_game_toml: bool,
    pub has_game_dir: bool,
    pub bundled_exe_present: bool,
    pub portable_shader_files: usize,
    pub gpu_family: Option<dxil_metal::GpuFamily>,
    pub has_moltenvk: bool,
    pub shader_namespace: Option<String>,
    pub shader_producers: std::collections::BTreeMap<&'static str, usize>,
    /// Checked portable inputs. Device pipeline creation needs a separate run.
    pub verified_shader_requests: usize,
    pub verified_pipeline_recipes: usize,
    pub host_mtl4a_files: usize,
    pub macos_framework_leaks: Vec<String>,
    pub codesign_ok: bool,
    pub adhoc: bool,
    pub issues: Vec<String>,
}

impl IosBundleVerifyReport {
    pub fn ok(&self) -> bool {
        self.issues.is_empty()
    }
}

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Render a complete, fullscreen-ready iOS/iPadOS `Info.plist`.
pub fn render_ios_info_plist(
    display_name: &str,
    exec_name: &str,
    bundle_id: &str,
    deployment_target: &str,
    target: IosTarget,
) -> String {
    ios_info_plist(
        display_name,
        exec_name,
        bundle_id,
        deployment_target,
        target,
        "1",
    )
}

fn ios_info_plist(
    display_name: &str,
    exec_name: &str,
    bundle_id: &str,
    deployment_target: &str,
    target: IosTarget,
    build: &str,
) -> String {
    let version = crate::steam_library::build_plan::bundle_version(build);
    let disp = xml_escape(display_name);
    let exec = xml_escape(exec_name);
    let bid = xml_escape(bundle_id);
    let min_os = xml_escape(deployment_target);
    let dt_plat = target.dt_platform_name();
    let platform = if target == IosTarget::Device {
        "iPhoneOS"
    } else {
        "iPhoneSimulator"
    };
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>en</string>
    <key>CFBundleDisplayName</key>
    <string>{disp}</string>
    <key>CFBundleExecutable</key>
    <string>{exec}</string>
    <key>CFBundleIdentifier</key>
    <string>{bid}</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>{disp}</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>1.0</string>
    <key>CFBundleVersion</key>
    <string>{version}</string>
    <key>CFBundleSupportedPlatforms</key>
    <array><string>{platform}</string></array>
    <key>DTPlatformName</key>
    <string>{dt_plat}</string>
    <key>LSRequiresIPhoneOS</key>
    <true/>
    <key>MinimumOSVersion</key>
    <string>{min_os}</string>
    <key>UIDeviceFamily</key>
    <array>
        <integer>1</integer>
        <integer>2</integer>
    </array>
    <key>UIRequiredDeviceCapabilities</key>
    <array>
        <string>arm64</string>
        <string>metal</string>
    </array>
    <key>UILaunchScreen</key>
    <dict/>
    <key>UIApplicationSceneManifest</key>
    <dict>
        <key>UIApplicationSupportsMultipleScenes</key>
        <false/>
        <key>UISceneConfigurations</key>
        <dict>
            <key>UIWindowSceneSessionRoleApplication</key>
            <array>
                <dict>
                    <key>UISceneConfigurationName</key>
                    <string>Default Configuration</string>
                </dict>
            </array>
        </dict>
    </dict>
    <key>UIStatusBarHidden</key>
    <true/>
    <key>UIViewControllerBasedStatusBarAppearance</key>
    <true/>
    <key>UIApplicationSupportsIndirectInputEvents</key>
    <true/>
    <key>GCSupportsControllerUserInteraction</key>
    <true/>
    <key>LSSupportsGameMode</key>
    <true/>
    <key>GCSupportsGameMode</key>
    <true/>
    <key>CADisableMinimumFrameDurationOnPhone</key>
    <true/>
    <key>UISupportedInterfaceOrientations</key>
    <array>
        <string>UIInterfaceOrientationLandscapeLeft</string>
        <string>UIInterfaceOrientationLandscapeRight</string>
    </array>
    <key>UISupportedInterfaceOrientations~ipad</key>
    <array>
        <string>UIInterfaceOrientationPortrait</string>
        <string>UIInterfaceOrientationPortraitUpsideDown</string>
        <string>UIInterfaceOrientationLandscapeLeft</string>
        <string>UIInterfaceOrientationLandscapeRight</string>
    </array>
</dict>
</plist>
"#
    )
}

/// Render a clean XcodeGen `project.yml` spec so developers can open, sign, and deploy the
/// packaged iOS target directly in Xcode if desired.
pub fn render_xcodegen_spec(
    target_name: &str,
    bundle_id: &str,
    deployment_target: &str,
    workspace_root: &Path,
    aot_objects: &[PathBuf],
    game_toml: &Path,
    game_dir: Option<&Path>,
    shader_cache_dir: Option<&Path>,
    opts: &IosBundleOptions,
) -> String {
    let profile = if opts.release { "release" } else { "debug" };
    let port_host_dir = workspace_root.join("ios/PortHost");
    let target_dir = cargo_target_dir(workspace_root);
    let lib_dir_device = if crate::runtime_sdk::is_sdk(workspace_root) {
        workspace_root.join("lib/ios")
    } else {
        target_dir.join(format!("aarch64-apple-ios/{profile}"))
    };
    let lib_dir_sim = if crate::runtime_sdk::is_sdk(workspace_root) {
        workspace_root.join("lib/ios-sim")
    } else {
        target_dir.join(format!("aarch64-apple-ios-sim/{profile}"))
    };
    let plist = game_toml.with_file_name("Info.plist");
    let mut signing = String::new();
    if signing::memory(opts) {
        signing.push_str(&format!(
            "        \"CODE_SIGN_ENTITLEMENTS[sdk=iphoneos*]\": \"{}/PortHost.entitlements\"\n",
            port_host_dir.display()
        ));
    }
    if let Some(team) = &opts.team {
        signing.push_str(&format!(
            "        CODE_SIGN_STYLE: Automatic\n        DEVELOPMENT_TEAM: \"{team}\"\n"
        ));
    } else if let Some(profile) = &opts.provisioning_profile {
        signing.push_str("        CODE_SIGN_STYLE: Manual\n");
        if let Ok(p) = signing::decode(profile) {
            if let Some(team) = signing::team_id(&p) {
                signing.push_str(&format!("        DEVELOPMENT_TEAM: \"{team}\"\n"));
            }
            if let Some(uuid) = p.get("UUID").and_then(crate::plist_xml::Value::as_string) {
                signing.push_str(&format!("        PROVISIONING_PROFILE: \"{uuid}\"\n"));
            }
        }
    }
    let mut ld_flags = vec!["\"-lport_loader\"".to_string(), "\"-lz\"".to_string()];
    ld_flags.push(format!(
        "\"-Wl,{}\"",
        crate::static_aot::builtin_link::FLAGS.join(",")
    ));
    for obj in aot_objects {
        ld_flags.push(format!("\"{}\"", obj.display()));
    }
    let mut resources = vec![format!(
        "      - path: \"{}\"\n        buildPhase: resources",
        game_toml.display()
    )];
    if let (Some(dir), Ok(text)) = (game_toml.parent(), fs::read_to_string(game_toml)) {
        let manifest = GameManifest::parse(&text);
        for name in [
            crate::steam_library::ACQUIRE_MANIFEST_FILENAME,
            "steam_appid.txt",
            "steam_registry.tsv",
        ] {
            let file = dir.join(name);
            if file.is_file() {
                resources.push(format!(
                    "      - path: \"{}\"\n        buildPhase: resources",
                    file.display()
                ));
            }
        }
        for (src_rel, _) in &manifest.ios_seed_files {
            let seed = dir.join(src_rel);
            if seed.is_file() {
                resources.push(format!(
                    "      - path: \"{}\"\n        buildPhase: resources",
                    seed.display()
                ));
            }
        }
    }
    let licenses = game_toml.with_file_name("Licenses");
    for dir in [Some(licenses.as_path()), game_dir, shader_cache_dir].into_iter().flatten() {
        resources.push(format!(
            "      - path: \"{}\"\n        type: folder\n        buildPhase: resources",
            dir.display()
        ));
    }
    format!(
        r#"name: {target_name}
options:
  bundleIdPrefix: com.portfactory
  deploymentTarget:
    iOS: "{deployment_target}"
targets:
  {target_name}:
    type: application
    platform: iOS
    deploymentTarget: "{deployment_target}"
    sources:
      - path: "{host_dir}/PortHostApp.swift"
      - path: "{host_dir}/MetalSurfaceView.swift"
      - path: "{host_dir}/KeyboardBridge.swift"
      - path: "{host_dir}/PhoneHaptics.swift"
      - path: "{host_dir}/TouchOverlayView.swift"
{resources}
    settings:
      base:
        PRODUCT_BUNDLE_IDENTIFIER: "{bundle_id}"
        SWIFT_OBJC_BRIDGING_HEADER: "{host_dir}/PortHost-Bridging-Header.h"
{signing}        INFOPLIST_FILE: "{plist}"
        DEAD_CODE_STRIPPING: YES
        # The static runtime references __mh_execute_header in the main executable.
        ENABLE_DEBUG_DYLIB: NO
        "LIBRARY_SEARCH_PATHS[sdk=iphoneos*]":
          - "{lib_dev}"
        "LIBRARY_SEARCH_PATHS[sdk=iphonesimulator*]":
          - "{lib_sim}"
        OTHER_LDFLAGS:
          - {ld_flags}
    dependencies:
      - sdk: Accelerate.framework
      - sdk: Metal.framework
      - sdk: QuartzCore.framework
      - sdk: UIKit.framework
      - sdk: Foundation.framework
      - sdk: CoreFoundation.framework
      - sdk: AudioToolbox.framework
      - sdk: AVFAudio.framework
      - sdk: GameController.framework
      - sdk: CoreHaptics.framework
      - sdk: VideoToolbox.framework
      - sdk: CoreMedia.framework
      - sdk: CoreVideo.framework
      - sdk: Security.framework
"#,
        host_dir = port_host_dir.display(),
        plist = plist.display(),
        resources = resources.join("\n"),
        lib_dev = lib_dir_device.display(),
        lib_sim = lib_dir_sim.display(),
        ld_flags = ld_flags.join("\n          - "),
    )
}

fn resolve_input(opts: &IosBundleOptions) -> Result<(PathBuf, BuildPlan)> {
    let src = fs::canonicalize(&opts.source)
        .with_context(|| format!("resolving source {}", opts.source.display()))?;
    let root = if src.is_dir() {
        src.as_path()
    } else {
        src.parent().context("missing game directory")?
    };
    let mut manifest = opts.manifest_override.as_deref();
    let mut exe = opts.exe_override.as_deref();
    if src.is_file() {
        if src
            .extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("toml"))
        {
            manifest = Some(&src);
        } else {
            exe = Some(
                src.file_name()
                    .and_then(|s| s.to_str())
                    .context("expected UTF-8 PE filename")?,
            );
        }
    }
    let plan = BuildPlan::resolve(
        root,
        BuildInput {
            workspace: Some(&opts.workspace_root),
            manifest,
            exe,
            title: opts.title_override.as_deref(),
            bundle_id: opts.bundle_id.as_deref(),
            ..Default::default()
        },
    )?;
    Ok((root.to_owned(), plan))
}

pub fn plan_storage(opts: &IosBundleOptions) -> Result<serde_json::Value> {
    let (root, plan) = resolve_input(opts)?;
    let mut storage = opts.storage_opt.clone().unwrap_or_default();
    storage.apply_manifest_config(&parse_manifest_storage_config(&plan.manifest.to_toml()));
    let dev = opts.device.as_deref().map(device::lookup).transpose()?;
    let mut data = crate::storage_opt::estimate_storage(
        &root,
        &opts.out_path,
        &storage,
        dev.as_ref().and_then(|d| d.free_bytes),
    )?;
    let family = shaders::target_family(opts)?;
    let device_family = dev
        .as_ref()
        .and_then(|d| device::gpu_family(&d.product_type));
    data["gpu_family"] = serde_json::json!(family.map(|v| format!("{v:?}")));
    data["device_gpu_family"] =
        serde_json::json!(device_family.map(|v| format!("Apple{}", v - 1000)));
    data["gpu_compatible"] = serde_json::json!(device_family
        .zip(family)
        .map(|(host, target)| host >= target as u32));
    data["exe"] = serde_json::json!(plan.exe_rel);
    data["bundle_id"] = serde_json::json!(plan.bundle_id);
    Ok(data)
}

fn ensure_ios_staticlib(
    explicit: Option<PathBuf>,
    workspace_root: &Path,
    target: IosTarget,
    release: bool,
    deployment_target: &str,
) -> Result<PathBuf> {
    use crate::runtime_sdk::{artifact, env_path, is_sdk};
    let explicit = explicit.or_else(|| env_path("PORT_IOS_STATICLIB"));
    if explicit.is_some() || is_sdk(workspace_root) {
        return artifact(
            workspace_root,
            &format!("lib/{}/libport_loader.a", target.static_macho_platform()),
            explicit,
        );
    }
    let profile = if release { "release" } else { "debug" };
    let lib_path = cargo_target_dir(workspace_root)
        .join(target.rust_target())
        .join(profile)
        .join("libport_loader.a");

    let mut cmd = Command::new("cargo");
    cmd.current_dir(workspace_root)
        .env("IPHONEOS_DEPLOYMENT_TARGET", deployment_target)
        .args([
            "build",
            "-p",
            "port-loader",
            "--lib",
            "--no-default-features",
            "--target",
            target.rust_target(),
        ]);
    if release {
        cmd.arg("--release");
    }
    let status = cmd
        .status()
        .with_context(|| format!("running cargo build for {}", target.rust_target()))?;
    if !status.success() {
        bail!(
            "cargo build for {} failed with status {status}",
            target.rust_target()
        );
    }
    if !lib_path.is_file() {
        bail!(
            "expected static library not found at {}",
            lib_path.display()
        );
    }
    Ok(lib_path)
}

/// Package a Windows x86-64 executable/game directory into a complete iOS `.app` or `.ipa`
/// bundle with statically linked signed ARM64 `.aot.o` code and precompiled Tier-1 shaders.
pub fn build_ios_bundle(opts: &IosBundleOptions) -> Result<IosBundleReport> {
    let (game_dir, plan) = resolve_input(opts)?;
    let [major, minor, patch] = precompiled::os_version(&opts.deployment_target)?;
    ensure!(
        major >= 26 && minor <= 255 && patch <= 255,
        "Metal 4 requires iOS 26.0 or newer"
    );
    let manual = opts
        .codesign_identity
        .as_deref()
        .is_some_and(|id| id != "-");
    ensure!(
        manual == opts.provisioning_profile.is_some(),
        "manual signing needs --sign ID and --provisioning-profile FILE"
    );
    ensure!(
        opts.team.is_none() || opts.codesign_identity.is_none(),
        "choose --team or manual --sign"
    );
    let device = if opts.target == IosTarget::Device {
        device::tools()?;
        let device = opts
            .device
            .as_deref()
            .map(|id| device::select(id, &opts.deployment_target, &game_dir))
            .transpose()?;
        ensure!(opts.team.is_some() || manual || opts.allow_adhoc, "device signing requires --team ID or --sign and --provisioning-profile. Use --allow-adhoc only for offline checks");
        device
    } else {
        ensure!(
            opts.device.is_none() && opts.team.is_none() && !manual,
            "Simulator builds use ad-hoc signing only"
        );
        None
    };
    let primary_exe = game_dir.join(&plan.exe_rel);
    let parsed_manifest = &plan.manifest;
    #[cfg(target_os = "macos")]
    vulkan::require_driver(
        &game_dir,
        &primary_exe,
        parsed_manifest,
        opts.moltenvk.is_some(),
    )?;
    // Check before replacing an existing output. Never remove or stage into
    // the signed source app when importing its cache.
    for src in opts
        .bundle_shader_cache_from
        .iter()
        .chain(&opts.shader_manifest)
        .chain(&opts.pso_manifest)
    {
        precompiled::ensure_outside_bundle(src, &opts.out_path)?;
    }
    if opts.out_path.exists() {
        ensure!(
            !game_dir.starts_with(opts.out_path.canonicalize()?),
            "choose a destination that does not contain the source game"
        );
    }
    precompiled::ensure_unsealed_destination(
        std::path::absolute(&opts.out_path)?
            .parent()
            .context("missing output parent")?,
    )?;
    let input = shaders::resolve(opts, parsed_manifest)?;
    let family = match &input {
        Some(shaders::Input::Import(v)) => v.bundle.gpu_family,
        Some(shaders::Input::Capture) => shaders::target_family(opts)?.map_or(0, |f| f as u32),
        None => 0,
    };
    if family != 0 {
        eprintln!("iOS shaders require Apple{} or newer", family - 1000);
        if let Some(dev) = &device {
            device::check_family(&dev.product_type, family)?;
        }
    }
    let title = plan.clean_title.clone();
    // The flat iOS layout puts the host beside the payload and frameworks.
    // A common install directory name ("Game") can be the inferred title.
    let mut exec_name = plan.exec_ident.clone();
    if ["Game", "ShaderCache", "Frameworks", "PkgInfo"]
        .iter()
        .any(|reserved| exec_name.eq_ignore_ascii_case(reserved))
    {
        exec_name.push_str("Host");
    }
    let bundle_id = plan.bundle_id.clone();

    let is_ipa = opts
        .out_path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("ipa"));

    ensure!(
        is_ipa || opts.out_path.extension().is_some_and(|e| e == "app"),
        "output must be .app or .ipa"
    );
    precompiled::ensure_outside_bundle(&game_dir, &opts.out_path)?;
    let stage_guard = TempDirGuard::beside(&opts.out_path)?;
    let stage_root = stage_guard.path().to_path_buf();
    let output = stage_root.join(
        opts.out_path
            .file_name()
            .context("missing iOS output name")?,
    );
    let app_dir = if is_ipa {
        stage_root.join("Payload").join(format!("{title}.app"))
    } else {
        output.clone()
    };
    fs::create_dir_all(&app_dir)?;
    #[cfg(target_os = "macos")]
    if let Some(src) = &opts.moltenvk {
        vulkan::stage(src, &app_dir, opts.target, &opts.deployment_target)?;
    }

    // 1. Write or copy `game.toml` (and any `[ios] seed_file` assets) into `<App>.app/`.
    crate::bundle_common::stage_licenses(&opts.workspace_root, &app_dir)?;
    let bundled_manifest = app_dir.join("game.toml");
    fs::write(&bundled_manifest, parsed_manifest.to_toml())?;
    if let Some(ref src_m) = plan.manifest_path {
        if let Some(src_dir) = src_m.parent() {
            for (src_rel, _) in &parsed_manifest.ios_seed_files {
                ensure!(
                    Path::new(src_rel)
                        .components()
                        .all(|c| matches!(c, std::path::Component::Normal(_))),
                    "invalid iOS seed path"
                );
                let src_file = src_dir.join(src_rel);
                if src_file.is_file() {
                    let dst_file = app_dir.join(src_rel);
                    if let Some(parent) = dst_file.parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    clone_or_copy(&src_file, &dst_file)
                        .with_context(|| format!("copying iOS seed file {}", src_file.display()))?;
                }
            }
        }
    }

    let shader_cache_dir = app_dir.join("ShaderCache");
    fs::create_dir_all(&shader_cache_dir)?;
    let runner = if opts.emit_static_aot || matches!(input, Some(shaders::Input::Capture)) {
        if !crate::runtime_sdk::is_sdk(&opts.workspace_root)
            && (opts.staticlib.is_some()
                || crate::runtime_sdk::env_path("PORT_IOS_STATICLIB").is_some())
            && crate::runtime_sdk::env_path("PORT_RUNNER").is_none()
        {
            let adjacent = std::env::current_exe()?.with_file_name("port-runner");
            ensure!(
                adjacent.is_file(),
                "set PORT_RUNNER to the host binary paired with --ios-staticlib"
            );
            Some(adjacent)
        } else {
            Some(build_release_binary(&opts.workspace_root, "port-runner")?)
        }
    } else {
        None
    };
    let sealed = input
        .map(|src| {
            src.prepare(
                opts,
                &bundled_manifest,
                &shader_cache_dir,
                runner.as_deref(),
            )
        })
        .transpose()?;

    // 2. Build (or reuse) `libport_loader.a` for the requested iOS target.
    let staticlib = ensure_ios_staticlib(
        opts.staticlib.clone(),
        &opts.workspace_root,
        opts.target,
        opts.release,
        &opts.deployment_target,
    )?;
    // 3. Offline-compile mapped PEs into signed-ready ARM64 Mach-O `.aot.o` objects.
    let mut aot_objects: Vec<PathBuf> = opts.extra_aot_objs.clone();
    let aot_stage_dir = stage_root.join("aot_objs");
    if opts.emit_static_aot {
        let runner = runner.as_ref().context("missing AOT runner")?;
        fs::create_dir_all(&aot_stage_dir)?;
        let mut cmd = Command::new(runner);
        cmd.env("IPHONEOS_DEPLOYMENT_TARGET", &opts.deployment_target);
        if let Some(profile) = &sealed {
            cmd.env("HOME", &stage_root)
                .env("TMPDIR", &stage_root)
                .env("PORT_LOG_DIR", stage_root.join("logs"))
                .env("TRANSLATOR_HOME", stage_root.join("drive"))
                .env("AW2_DRIVE_C", stage_root.join("drive"))
                .env("PORT_SHADER_COMPILER", profile.bundle.policy().as_str())
                .env("PORT_SHADER_BACKEND", "cache-only")
                .env("PORT_SHADER_FINGERPRINT", &profile.bundle.namespace)
                .env("PORT_SHADER_CACHE", "0")
                .env("PORT_SHADER_CACHE_FALLBACK", &shader_cache_dir)
                .env("PORT_SHADER_MANIFEST", "0")
                .env("PORT_PSO_MANIFEST", "0")
                .env("PORT_PSO_CACHE", stage_root.join("pso"))
                .env_remove("PORT_SHADER_TARGET")
                .env_remove("PORT_SHADER_SELECTION");
        }
        cmd.arg("--manifest")
            .arg(&bundled_manifest)
            .arg("--game-dir")
            .arg(&game_dir)
            .arg("--pe")
            .arg(&primary_exe)
            .arg("--emit-static-o")
            .arg(&aot_stage_dir)
            .arg("--static-platform")
            .arg(opts.target.static_macho_platform());
        if opts.aot_max_funcs > 0 {
            cmd.arg("--aot-max-funcs")
                .arg(opts.aot_max_funcs.to_string());
        }
        let out = cmd
            .output()
            .with_context(|| format!("running {} --emit-static-o", runner.display()))?;
        if !out.stdout.is_empty() {
            print!("{}", String::from_utf8_lossy(&out.stdout));
        }
        if !out.status.success() {
            bail!(
                "port-runner --emit-static-o failed (status {}): {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        aot_objects.extend(crate::static_aot::emitted_objects(
            &aot_stage_dir,
            &primary_exe,
        )?);
    }

    // 4. Compile & link the native ARM64 iOS host binary (`ios/PortHost/*.swift` + `.aot.o` + `libport_loader.a`).
    let sdk_out = Command::new("xcrun")
        .args(["--sdk", opts.target.sdk_name(), "--show-sdk-path"])
        .output()
        .with_context(|| format!("resolving {} SDK path via xcrun", opts.target.sdk_name()))?;
    if !sdk_out.status.success() {
        bail!(
            "xcrun --sdk {} --show-sdk-path failed: {}",
            opts.target.sdk_name(),
            String::from_utf8_lossy(&sdk_out.stderr).trim()
        );
    }
    let sdk_path = String::from_utf8_lossy(&sdk_out.stdout).trim().to_string();

    let host_dir = opts.workspace_root.join("ios/PortHost");
    let bridging_header = host_dir.join("PortHost-Bridging-Header.h");
    let swift_sources = [
        host_dir.join("PortHostApp.swift"),
        host_dir.join("MetalSurfaceView.swift"),
        host_dir.join("KeyboardBridge.swift"),
        host_dir.join("PhoneHaptics.swift"),
        host_dir.join("TouchOverlayView.swift"),
    ];
    if !bridging_header.is_file() {
        bail!(
            "required iOS host file missing: {}",
            bridging_header.display()
        );
    }
    for req in &swift_sources {
        if !req.is_file() {
            bail!("required iOS host file missing: {}", req.display());
        }
    }

    let exec_path = app_dir.join(&exec_name);
    let mut swift = Command::new("xcrun");
    swift
        .args(["--sdk", opts.target.sdk_name(), "swiftc"])
        .arg("-target")
        .arg(opts.target.swift_triple(&opts.deployment_target))
        .arg("-sdk")
        .arg(&sdk_path)
        .arg("-import-objc-header")
        .arg(&bridging_header);
    for src in &swift_sources {
        swift.arg(src);
    }
    if opts.release {
        swift.arg("-O");
    }
    for obj in &aot_objects {
        swift.arg(obj);
    }
    swift
        .arg(&staticlib)
        .arg("-lz")
        .args(["-Xlinker", "-dead_strip"]);
    for arg in crate::static_aot::builtin_link::FLAGS {
        swift.args(["-Xlinker", *arg]);
    }
    let frameworks = [
        "Accelerate",
        "Metal",
        "QuartzCore",
        "UIKit",
        "Foundation",
        "CoreFoundation",
        "AudioToolbox",
        "AVFAudio",
        "GameController",
        "CoreHaptics",
        "VideoToolbox",
        "CoreMedia",
        "CoreVideo",
        "Security",
    ];
    if opts.target == IosTarget::Device {
        swift.args(["-Xlinker", "-weak_framework", "-Xlinker", "MetalFX"]);
    }
    for fw in frameworks {
        swift.arg("-framework").arg(fw);
    }
    swift.args([
        "-Xlinker",
        "-rpath",
        "-Xlinker",
        "@executable_path/Frameworks",
    ]);
    swift.arg("-o").arg(&exec_path);

    let link_out = swift
        .output()
        .context("invoking xcrun swiftc to link iOS binary")?;
    if !link_out.status.success() {
        bail!(
            "iOS swiftc link failed (status {}):\n{}\n{}",
            link_out.status,
            String::from_utf8_lossy(&link_out.stdout),
            String::from_utf8_lossy(&link_out.stderr),
        );
    }

    // 5. Write `Info.plist`, `PkgInfo`, and optional `embedded.mobileprovision`.
    let mut plist = ios_info_plist(
        &title,
        &exec_name,
        &bundle_id,
        &opts.deployment_target,
        opts.target,
        &plan.build_id,
    );
    if !aot_objects.is_empty() {
        let linked = crate::static_aot::linked_modules(&exec_path)?;
        crate::static_aot::check_count(linked, aot_objects.len())?;
        plist = crate::static_aot::mark_plist(&plist, linked);
    }
    if let Some(profile) = &sealed {
        let pin = format!(
            "<dict>\n    <key>{}</key>\n    <string>{}</string>",
            shaders::PLIST_KEY,
            profile.bundle.namespace
        );
        plist = plist.replacen("<dict>", &pin, 1);
    }
    let mut info = crate::plist_xml::Value::from_reader_xml(plist.as_bytes())?;
    let dict = info
        .as_dictionary_mut()
        .context("invalid generated plist")?;
    if let Ok(raw) = device::checked(Command::new("xcrun").args([
        "--sdk",
        opts.target.sdk_name(),
        "--show-sdk-version",
    ])) {
        let version = String::from_utf8(raw)?.trim().to_owned();
        dict.insert(
            "DTSDKName".into(),
            format!("{}{version}", opts.target.sdk_name()).into(),
        );
        dict.insert("DTPlatformVersion".into(), version.into());
    }
    if opts.team.is_some() {
        // Xcode inserts TARGETED_DEVICE_FAMILY while processing Info.plist.
        dict.remove("UIDeviceFamily");
    }
    if app_dir.join("AppIcon.png").is_file() {
        dict.insert("CFBundleIconName".into(), "AppIcon".into());
    }
    info.to_file_xml(app_dir.join("Info.plist"))?;
    fs::write(app_dir.join("PkgInfo"), b"APPL????")?;

    // 6. Always copy or optimize all game files (EXEs, DLLs, assets) directly inside `<App>.app/Game/`.
    let bundle_game_dir = app_dir.join("Game");
    let mut storage_opt_report: Option<StorageOptReport> = None;
    let active_sopt = opts
        .storage_opt
        .as_ref()
        .filter(|o| o.is_enabled())
        .map(|base| {
            let mut sopt = base.clone();
            sopt.workspace_root = Some(opts.workspace_root.clone());
            if let Ok(text) = fs::read_to_string(&bundled_manifest) {
                let mcfg = parse_manifest_storage_config(&text);
                sopt.apply_manifest_config(&mcfg);
            }
            // Always keep any DLL whose static AOT object is linked into the executable.
            for obj in &aot_objects {
                if let Some(fname) = obj.file_name().and_then(|s| s.to_str()) {
                    let lower = fname.to_ascii_lowercase();
                    if let Some(mod_name) = lower.strip_suffix(".aot.o") {
                        if mod_name.ends_with(".dll") {
                            sopt.keep_dlls.insert(mod_name.to_string());
                        }
                    }
                }
            }
            sopt
        });

    let skip_self = fs::canonicalize(&app_dir).ok();
    if let Some(ref sopt) = active_sopt {
        let rep = optimize_game_assets(&game_dir, &bundle_game_dir, sopt, skip_self.as_deref())
            .with_context(|| format!("optimizing game files from {}", game_dir.display()))?;
        storage_opt_report = Some(rep);
    } else {
        copy_dir_recursive(&game_dir, &bundle_game_dir, skip_self.as_deref())
            .with_context(|| format!("copying game files from {}", game_dir.display()))?;
    }

    plan.stage_metadata(&app_dir)?;

    // 7. Precompile embedded PE shaders & copy optional portable Tier-1 ShaderCache (no `*.mtl4a`).
    let shaders_bundled = sealed.as_ref().map_or(0, |s| s.producers.values().sum());
    if sealed.is_none() && opts.precompile_shaders {
        if crate::pso_prewarm::package_policy(parsed_manifest)? == dxil_metal::CompilerPolicy::Msc {
            eprintln!("warning: skipping embedded shader scan. {}", shaders::LOOSE_MSC);
        } else {
            eprintln!("No shader inventory supplied. For games with shaders use ios-bundle --from-mac-capture DIR.");
        }
    }

    signing::sign(
        opts,
        &app_dir,
        &stage_root,
        &exec_name,
        &bundle_id,
        device.as_ref().map(|d| d.udid.as_str()),
    )?;
    let mut verify =
        verify_with_options(&app_dir, opts.allow_adhoc && opts.team.is_none() && !manual)?;
    if let Some(device) = device.as_ref().filter(|_| !verify.adhoc) {
        signing::check_device(
            &signing::decode(&app_dir.join("embedded.mobileprovision"))?,
            &device.udid,
        )?;
    }
    ensure!(
        verify.ok()
            && verify.macho_platform_id == opts.target.expected_macho_platform_id()
            && verify.shader_namespace.as_ref() == sealed.as_ref().map(|s| &s.bundle.namespace),
        "iOS verification failed: {:?}",
        verify.issues
    );
    verify.bundle_path = opts.out_path.clone();
    verify.is_ipa = is_ipa;
    if is_ipa {
        let abs_ipa = std::path::absolute(&output)?;
        let zip_out = Command::new("/usr/bin/zip")
            .current_dir(&stage_root)
            .args(["-ryq"])
            .arg(&abs_ipa)
            .arg("Payload")
            .output()
            .context("packaging Payload/<App>.app into .ipa via /usr/bin/zip")?;
        if !zip_out.status.success() {
            bail!(
                "zip failed creating {} (status {}): {}",
                abs_ipa.display(),
                zip_out.status,
                String::from_utf8_lossy(&zip_out.stderr).trim()
            );
        }
    }

    if is_ipa {
        fs::rename(&output, &opts.out_path)?;
    } else {
        publish_app(&output, &opts.out_path)?;
    }

    // 10. Optional XcodeGen `project.yml` emission next to `out_path`.
    let xcodegen_spec_path = if opts.emit_xcodegen_spec {
        let parent = opts
            .out_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let aot_persist_dir = parent.join(format!("{exec_name}_StaticAot"));
        let mut persisted_objs = Vec::new();
        if !aot_objects.is_empty() {
            fs::create_dir_all(&aot_persist_dir)?;
            for obj in &aot_objects {
                if let Some(fname) = obj.file_name() {
                    let dst = aot_persist_dir.canonicalize()?.join(fname);
                    clone_or_copy(obj, &dst)?;
                    persisted_objs.push(dst);
                }
            }
        }
        let spec_path = parent.join(format!("{exec_name}.project.yml"));
        let resources = if is_ipa {
            let persistent = parent.join(format!("{exec_name}_Resources.app"));
            publish_app(&app_dir, &persistent)?;
            persistent.canonicalize()?
        } else {
            opts.out_path.canonicalize()?
        };
        let yaml = render_xcodegen_spec(
            &exec_name,
            &bundle_id,
            &opts.deployment_target,
            &opts.workspace_root,
            &persisted_objs,
            &resources.join("game.toml"),
            Some(&resources.join("Game")),
            Some(&resources.join("ShaderCache")),
            opts,
        );
        fs::write(&spec_path, yaml)?;
        Some(spec_path)
    } else {
        None
    };

    Ok(IosBundleReport {
        title,
        bundle_id,
        executable_name: exec_name,
        target: opts.target,
        output_path: opts.out_path.clone(),
        is_ipa,
        primary_exe_rel: plan.exe_rel,
        static_aot_objects: aot_objects,
        shaders_bundled,
        signed: true,
        xcodegen_spec_path,
        storage_opt_report,
        verify,
    })
}

/// Inspect a Mach-O 64-bit binary header and extract `(arch_name, platform_id, platform_name)`.
fn parse_macho_header_platform(bytes: &[u8]) -> Result<(String, u32, String)> {
    if bytes.len() < 32 {
        bail!(
            "binary too short ({} bytes) to be a Mach-O executable",
            bytes.len()
        );
    }
    let rd32 = |off: usize| -> u32 { u32::from_le_bytes(bytes[off..off + 4].try_into().unwrap()) };
    let magic = rd32(0);
    if magic != 0xFEED_FACF {
        bail!("unexpected Mach-O magic {magic:#010x} (expected MH_MAGIC_64 0xfeedfacf)");
    }
    let cputype = rd32(4);
    let arch = match cputype {
        0x0100_000C => "arm64".to_string(),
        0x0100_0007 => "x86_64".to_string(),
        other => format!("cputype({other:#x})"),
    };
    let ncmds = rd32(16) as usize;
    let mut off = 32usize;
    let mut plat_id = 0u32;
    for _ in 0..ncmds {
        if off + 8 > bytes.len() {
            break;
        }
        let cmd = rd32(off);
        let cmdsize = rd32(off + 4) as usize;
        if cmdsize < 8 || off + cmdsize > bytes.len() {
            break;
        }
        if cmd == 0x32 && cmdsize >= 24 {
            // LC_BUILD_VERSION
            plat_id = rd32(off + 8);
            break;
        }
        off += cmdsize;
    }
    let plat_name = match plat_id {
        1 => "macOS",
        2 => "iOS",
        7 => "iOS-Simulator",
        0 => "unknown",
        _ => "other",
    }
    .to_string();
    Ok((arch, plat_id, plat_name))
}

/// Verify an iOS `.app` bundle or `.ipa` archive for ARM64 iOS Mach-O platform validity,
/// embedded static AOT modules, zero macOS framework leaks, flat bundle layout, portable
/// shader cache hygiene (zero host-specific `*.mtl4a` files), and valid code signature.
fn read_plist_as_xml(path: &Path) -> Result<String, String> {
    let raw = fs::read(path).map_err(|e| e.to_string())?;
    if raw.starts_with(b"bplist") {
        let out = Command::new("/usr/bin/plutil")
            .args(["-convert", "xml1", "-o", "-"])
            .arg(path)
            .output()
            .map_err(|e| format!("plutil failed: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "plutil -convert xml1 failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        return String::from_utf8(out.stdout).map_err(|e| e.to_string());
    }
    String::from_utf8(raw).map_err(|e| e.to_string())
}

// Symbols carry the normalized module filename and a hash of the mapped image.
// The runtime checks that hash after mapping. Here check the packaged filenames.
#[cfg(all(target_arch = "aarch64", target_os = "macos"))]
fn check_module_payloads(app: &Path, ids: &std::collections::BTreeSet<String>) -> Result<()> {
    use x86_runtime::emu::static_macho::sanitize_symbol_id;
    let game = app.join("Game");
    ensure!(
        game.is_dir() && !game.is_symlink(),
        "missing Game directory"
    );
    let primary = GameManifest::parse(&fs::read_to_string(app.join("game.toml"))?)
        .exe
        .context("missing primary exe")?;
    let stem = |name: &str| {
        let id = sanitize_symbol_id(name, [0, 0]);
        id.trim_end_matches("_00000000").to_owned()
    };
    let modules: std::collections::BTreeSet<_> = ids
        .iter()
        .filter_map(|id| id.rsplit_once('_').map(|(stem, _)| stem))
        .collect();
    ensure!(
        modules.len() == ids.len() && modules.contains(stem(&primary).as_str()),
        "missing primary descriptor or duplicate modules"
    );
    let bundled: std::collections::BTreeSet<_> = crate::scanner::collect_pe_files(&game)?
        .iter()
        .filter_map(|p| p.file_name()?.to_str())
        .map(stem)
        .collect();
    for module in modules {
        ensure!(
            bundled.contains(module),
            "missing PE for linked module {module}"
        );
    }
    Ok(())
}

pub fn verify_ios_bundle(path: &Path) -> Result<IosBundleVerifyReport> {
    verify_with_options(path, false)
}

pub fn verify_with_options(path: &Path, allow_adhoc: bool) -> Result<IosBundleVerifyReport> {
    if !path.exists() {
        bail!("bundle not found: {}", path.display());
    }
    let is_ipa = path.is_file()
        && path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("ipa"));

    let (app_dir, _temp_extract): (PathBuf, Option<TempDirGuard>) = if is_ipa {
        let guard = TempDirGuard::create_unique("port-ios-verify")?;
        let tmp = guard.path().to_path_buf();
        let out = Command::new("/usr/bin/unzip")
            .args(["-qq"])
            .arg(path)
            .arg("-d")
            .arg(&tmp)
            .output()
            .context("extracting .ipa via /usr/bin/unzip")?;
        if !out.status.success() {
            bail!(
                "unzip failed on {}: {}",
                path.display(),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        let payload = tmp.join("Payload");
        let found = fs::read_dir(&payload)
            .ok()
            .and_then(|mut rd| {
                rd.find_map(|e| {
                    let p = e.ok()?.path();
                    (p.is_dir() && p.extension().and_then(|x| x.to_str()) == Some("app"))
                        .then_some(p)
                })
            })
            .ok_or_else(|| {
                anyhow::anyhow!("{} does not contain Payload/<App>.app", path.display())
            })?;
        (found, Some(guard))
    } else {
        (path.to_path_buf(), None)
    };

    let mut issues = Vec::new();
    let plist_path = app_dir.join("Info.plist");
    let plist_xml = match read_plist_as_xml(&plist_path) {
        Ok(s) => s,
        Err(e) => {
            issues.push(format!("missing Info.plist: {e}"));
            String::new()
        }
    };
    let bundle_id = extract_plist_string(&plist_xml, "CFBundleIdentifier").unwrap_or_default();
    let executable_name =
        extract_plist_string(&plist_xml, "CFBundleExecutable").unwrap_or_default();
    if bundle_id.is_empty() {
        issues.push("Info.plist missing CFBundleIdentifier".into());
    }
    if executable_name.is_empty() {
        issues.push("Info.plist missing CFBundleExecutable".into());
    }
    if !plist_xml.is_empty() && !plist_xml.contains("<key>UILaunchScreen</key>") {
        issues.push("Info.plist missing UILaunchScreen (iOS will letterbox to 320x480)".into());
    }
    if !plist_xml.is_empty() && !plist_xml.contains("<key>UIApplicationSceneManifest</key>") {
        issues.push("Info.plist missing UIApplicationSceneManifest (required for UIScene lifecycle on iOS 26+)".into());
    }
    if plist_xml.contains("<key>UIFileSharingEnabled</key>")
        || plist_xml.contains("<key>LSSupportsOpeningDocumentsInPlace</key>")
    {
        issues.push(
            "Info.plist exposes Documents file sharing; game payloads must be bundled inside Game/"
                .into(),
        );
    }

    if !extract_plist_string(&plist_xml, "MinimumOSVersion")
        .and_then(|s| precompiled::os_version(&s).ok())
        .is_some_and(|v| v >= [26, 0, 0])
    {
        issues.push("MinimumOSVersion must be at least 26.0".into());
    }
    ensure!(!executable_name.contains('/'), "invalid CFBundleExecutable");
    let exec_path = app_dir.join(&executable_name);
    let mut macho_arch = String::from("missing");
    let mut macho_platform_id = 0u32;
    let mut macho_platform_name = String::from("unknown");
    let mut static_aot_modules = 0usize;
    let mut macos_framework_leaks = Vec::new();

    if executable_name.is_empty() || !exec_path.is_file() {
        issues.push(format!("main executable missing: {}", exec_path.display()));
    } else {
        let bin_bytes = fs::read(&exec_path)?;
        match parse_macho_header_platform(&bin_bytes) {
            Ok((arch, pid, pname)) => {
                macho_arch = arch;
                macho_platform_id = pid;
                macho_platform_name = pname;
                if macho_arch != "arm64" {
                    issues.push(format!("executable arch is {macho_arch}, expected arm64"));
                }
                if macho_platform_id != 2 && macho_platform_id != 7 {
                    issues.push(format!(
                        "executable LC_BUILD_VERSION platform is {macho_platform_name} ({macho_platform_id}), expected iOS (2) or iOS-Simulator (7)"
                    ));
                }
            }
            Err(e) => issues.push(format!("invalid Mach-O executable: {e}")),
        }

        let expected = extract_plist_string(&plist_xml, crate::static_aot::PLIST_KEY);
        match crate::static_aot::linked_module_ids(&exec_path) {
            Ok(ids) => {
                let n = ids.len();
                #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
                if n != 0 {
                    if let Err(e) = check_module_payloads(&app_dir, &ids) {
                        issues.push(format!("static AOT inventory: {e}"));
                    }
                }
                static_aot_modules = n;
                if expected.is_none() && n != 0 {
                    issues.push("missing PortStaticAOTModules".into());
                }
                if let Some(expected) = expected {
                    if let Err(e) = crate::static_aot::check_count(n, expected.parse().unwrap_or(0))
                    {
                        issues.push(e.to_string());
                    }
                }
            }
            Err(e) => issues.push(format!("static AOT verification failed: {e}")),
        }
        if let Ok(Some(deps)) = otool_linked_libs(&exec_path, None) {
            for forbidden in ["AppKit.framework", "IOKit.framework", "CoreAudio.framework"] {
                if deps.iter().any(|d| d.contains(forbidden)) {
                    macos_framework_leaks.push(forbidden.to_string());
                }
            }
        }
        if !macos_framework_leaks.is_empty() {
            issues.push(format!(
                "links macOS-only framework(s): {}",
                macos_framework_leaks.join(", ")
            ));
        }
    }

    if let Err(e) = crate::bundle_common::verify_licenses(&app_dir) {
        issues.push(e.to_string());
    }
    let game_toml_path = app_dir.join("game.toml");
    let has_game_toml = game_toml_path.is_file();
    if !has_game_toml {
        issues.push("missing flat bundle game.toml".into());
    }
    let game_dir = app_dir.join("Game");
    let game_meta = fs::symlink_metadata(&game_dir).ok();
    let has_game_dir = game_meta
        .as_ref()
        .is_some_and(|m| m.is_dir() && !m.file_type().is_symlink());
    if game_meta
        .as_ref()
        .is_some_and(|m| m.file_type().is_symlink())
    {
        issues.push("Game/ must be a real bundled directory inside the .app, not a symlink".into());
    } else if !has_game_dir {
        issues.push("missing flat bundle Game/ directory".into());
    }
    let mut bundled_exe_present = false;
    let game_dir_has_files = has_game_dir
        && fs::read_dir(&game_dir)
            .ok()
            .and_then(|mut rd| rd.next())
            .is_some();
    if has_game_dir && !game_dir_has_files {
        issues.push("Game/ directory is empty (all game EXEs, DLLs, and assets must be bundled inside the .app)".into());
    }
    for root in [&app_dir, &game_dir] {
        let manifest = root.join("game.toml");
        if manifest.is_file() {
            let m = GameManifest::parse(&fs::read_to_string(&manifest)?);
            if m.launch_env
                .iter()
                .any(|(k, v)| !port_manifest::launch_env::safe_env_entry(k, v))
                || !crate::steam_library::redact_launch_args(&m.split_args())
                    .1
                    .is_empty()
            {
                issues.push("unsafe launch_env or arguments in game.toml".into());
            }
            if root == &app_dir {
                let primary = m.exe.as_deref().filter(|_|has_game_dir)
                    .and_then(|rel| crate::steam_library::build_plan::valid_exe(&game_dir, rel));
                bundled_exe_present = primary.as_ref()
                    .and_then(|p| fs::read(p).ok())
                    .is_some_and(|b| pe_image::Pe::parse(&b).is_ok());
                if !bundled_exe_present {
                    issues.push(
                        "game.toml must select an AMD64 PE32+ executable inside Game/".into(),
                    );
                }
                #[cfg(target_os = "macos")]
                if let Some(exe) = primary.filter(|_| bundled_exe_present) {
                    if let Err(e) = vulkan::require_driver(
                        &game_dir,
                        &exe,
                        &m,
                        app_dir.join(vulkan::DRIVER).is_file(),
                    ) {
                        issues.push(e.to_string());
                    }
                }
                if let Some(cwd) = m.working_dir {
                    let dir = game_dir.join(cwd.replace('\\', "/"));
                    if !dir.is_dir() || !dir.canonicalize()?.starts_with(game_dir.canonicalize()?) {
                        issues.push("invalid game.toml working_dir".into());
                    }
                }
            }
        }
        let acq = root.join(crate::steam_library::ACQUIRE_MANIFEST_FILENAME);
        if acq.is_file()
            && !crate::steam_library::load_acquire_manifest(&acq)
                .is_ok_and(|a| !a.had_unredacted_secrets)
        {
            issues.push("invalid or unsafe port-acquire-manifest.json".into());
        }
    }

    #[cfg(target_os = "macos")]
    if app_dir.join(vulkan::DRIVER).symlink_metadata().is_ok() {
        let target = if macho_platform_id == 2 {
            IosTarget::Device
        } else {
            IosTarget::Simulator
        };
        let min = extract_plist_string(&plist_xml, "MinimumOSVersion").unwrap_or_default();
        if let Err(e) = vulkan::verify(&app_dir, &exec_path, target, &min) {
            issues.push(format!("invalid MoltenVK: {e:#}"));
        }
    }
    let shader_scan = scan_shader_cache(&app_dir.join("ShaderCache"), &app_dir);
    let portable_shader_files = shader_scan.aw2s_files;
    let host_mtl4a_files = shader_scan.mtl4a_files.len();
    if host_mtl4a_files > 0 {
        issues.push(format!(
            "ShaderCache contains {host_mtl4a_files} host-specific *.mtl4a archive(s) (not portable to iOS)"
        ));
    }

    let codesign_ok = codesign_verify_deep_strict(&app_dir).is_ok_and(|o| o.status.success());
    if !codesign_ok {
        issues.push("missing or invalid code signature".into());
    }
    let adhoc = is_adhoc(&app_dir);
    if macho_platform_id == 2 && !(allow_adhoc && adhoc) {
        if adhoc {
            issues.push("ad-hoc signing cannot install on a physical device".into());
        }
        if !app_dir.join("embedded.mobileprovision").is_file() {
            issues.push("missing embedded.mobileprovision".into());
        } else if codesign_ok {
            if let Err(e) = signing::verify_profile(&app_dir, &bundle_id) {
                issues.push(format!("invalid provisioning profile: {e:#}"));
            }
        }
    }
    let pin = extract_plist_string(&plist_xml, shaders::PLIST_KEY);
    let mut gpu_family = None;
    let mut shader_namespace = None;
    let mut shader_producers = Default::default();
    let mut verified_shader_requests = 0;
    let mut verified_pipeline_recipes = 0;
    let platform = match macho_platform_id {
        2 => Some(precompiled::Platform::Ios),
        7 => Some(precompiled::Platform::IosSimulator),
        _ => None, // Already reported by the Mach-O check.
    };
    if let Some(platform) = platform {
        match precompiled::verify_ios_if_present(&app_dir.join("ShaderCache"), platform) {
            Ok(Some(profile)) => {
                if let Err(e) =
                    crate::bundle_common::check_sealed_extras(&app_dir, &profile.bundle.root)
                {
                    issues.push(e.to_string());
                }
                if pin.as_ref() != Some(&profile.bundle.namespace) {
                    issues.push("Info.plist shader namespace differs from the inventory".into());
                }
                if extract_plist_string(&plist_xml, "MinimumOSVersion")
                    .as_deref()
                    .and_then(|s| precompiled::os_version(s).ok())
                    != precompiled::os_version(&profile.minimum_os).ok()
                {
                    issues
                        .push("Info.plist MinimumOSVersion differs from the shader target".into());
                }
                #[cfg(target_os = "macos")]
                if let Err(e) =
                    d3d12_metal::metal::pso_manifest::verify_mobile_stages(&profile.bundle)
                {
                    issues.push(e);
                }
                gpu_family = dxil_metal::GpuFamily::apple_target(profile.bundle.gpu_family);
                verified_shader_requests = profile.bundle.requests;
                verified_pipeline_recipes = profile.bundle.recipes;
                shader_namespace = Some(profile.bundle.namespace);
                shader_producers = profile.producers;
            }
            Ok(None) if pin.is_some() => {
                issues.push("missing required iOS shader inventory".into())
            }
            Ok(None) if portable_shader_files > 0 => issues.push(shaders::LOOSE_MSC.into()),
            Ok(None) => {}
            Err(e) => issues.push(format!("invalid iOS shader inventory: {e}")),
        }
    }

    Ok(IosBundleVerifyReport {
        bundle_path: path.to_path_buf(),
        is_ipa,
        bundle_id,
        executable_name,
        macho_arch,
        macho_platform_id,
        macho_platform_name,
        static_aot_modules,
        has_game_toml,
        has_game_dir,
        bundled_exe_present,
        portable_shader_files,
        gpu_family,
        has_moltenvk: app_dir.join("Frameworks/libMoltenVK.dylib").is_file(),
        shader_namespace,
        shader_producers,
        verified_shader_requests,
        verified_pipeline_recipes,
        host_mtl4a_files,
        macos_framework_leaks,
        codesign_ok,
        adhoc,
        issues,
    })
}

pub(crate) fn is_adhoc(app: &Path) -> bool {
    Command::new("codesign")
        .args(["-dv", "--verbose=2"])
        .arg(app)
        .output()
        .is_ok_and(|o| {
            o.status.success() && String::from_utf8_lossy(&o.stderr).contains("Signature=adhoc")
        })
}

pub fn format_ios_bundle_verify_report(r: &IosBundleVerifyReport) -> String {
    let mut s = String::new();
    s.push_str(&format!(
        "=== iOS Bundle Verification ({}) ===\n",
        r.bundle_path.display()
    ));
    s.push_str(&format!(
        "  Format              : {}\n",
        if r.is_ipa {
            ".ipa archive"
        } else {
            ".app bundle"
        }
    ));
    s.push_str(&format!("  Bundle ID           : {}\n", r.bundle_id));
    s.push_str(&format!("  Executable          : {}\n", r.executable_name));
    s.push_str(&format!(
        "  Mach-O Target       : {} / {} (platform {})\n",
        r.macho_arch, r.macho_platform_name, r.macho_platform_id
    ));
    s.push_str(&format!(
        "  Static AOT Modules  : {} linked in signed __TEXT\n",
        r.static_aot_modules
    ));
    s.push_str(&format!(
        "  Flat Bundle Layout  : game.toml={} Game/={} primary_exe={}\n",
        r.has_game_toml, r.has_game_dir, r.bundled_exe_present
    ));
    s.push_str(&format!(
        "  ShaderCache         : {} portable .aw2s, {} host .mtl4a\n",
        r.portable_shader_files, r.host_mtl4a_files
    ));
    if r.has_moltenvk {
        s.push_str("  Vulkan              : embedded MoltenVK\n");
    }
    if let Some(family) = &r.gpu_family {
        s.push_str(&format!("  GPU family minimum    : {family:?}\n"));
    }
    if let Some(namespace) = &r.shader_namespace {
        s.push_str(&format!(
            "  Shader inventory    : {namespace}, {} standalone requests, {} portable recipes, libraries by producer {:?}\n",
            r.verified_shader_requests, r.verified_pipeline_recipes, r.shader_producers
        ));
    } else {
        s.push_str("  Shader inventory    : none verified. Loose library targets and coverage are unknown\n");
    }
    s.push_str(&format!(
        "  Code Signature      : {}\n",
        if r.adhoc && r.codesign_ok {
            "ad-hoc (not installable on a physical device)"
        } else if r.codesign_ok {
            "valid"
        } else {
            "unsigned / invalid"
        }
    ));
    if r.issues.is_empty() {
        s.push_str("  Verdict             : [OK] Bundle checks passed. Device execution remains unverified\n");
    } else {
        s.push_str(&format!(
            "  Verdict             : [FAIL] {} issue(s)\n",
            r.issues.len()
        ));
        for i in &r.issues {
            s.push_str(&format!("    - {i}\n"));
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ios_plan_resolves_nested_pe_and_stages_only_sanitized_launch_metadata() {
        use crate::steam_library::ACQUIRE_MANIFEST_FILENAME;
        use crate::win32_db::test_pe_fixture::build_synthetic_pe;

        let tmp = TempDirGuard::create_unique("ios-plan").unwrap();
        let game = tmp.path().join("Install");
        let app = tmp.path().join("Sample.app");
        let nested = "Binaries/Win64/Client-Shipping.exe";
        fs::create_dir_all(game.join("Binaries/Win64")).unwrap();
        let pe = build_synthetic_pe(false, &[0x31, 0xc0, 0xc3], &[], false);
        fs::write(game.join(nested), &pe).unwrap();
        fs::write(game.join("Launcher.exe"), &pe).unwrap();
        let raw = r#"{
          "schema_version":1,"store":"steam","app_id":"101","working_dir":"Binaries",
          "launch_args":["-epicusername","private-name","--token","private-token","-lang","fr","-epicapp=public"],
          "launch_env":{"LOCALE":"en","PASSWORD":"private-password","FLAGS":"-auth_password=private-value"}
        }"#;
        fs::write(game.join(ACQUIRE_MANIFEST_FILENAME), raw).unwrap();
        fs::write(
            game.join("game.toml"),
            r#"[runtime]
args = "-lang=en -epicuserid=Default-Epic-User --secret=private-secret"
"#,
        )
        .unwrap();
        let mut opts = IosBundleOptions::new(tmp.path().to_owned(), game.clone(), app.clone());
        let (_, plan) = resolve_input(&opts).unwrap();
        assert_eq!(plan.exe_rel, nested);
        assert_eq!(plan.bundle_id, "com.portfactory.steam.101");
        fs::create_dir_all(&app).unwrap();
        fs::write(app.join("game.toml"), plan.manifest.to_toml()).unwrap();
        copy_dir_recursive(&game, &app.join("Game"), None).unwrap();
        plan.stage_metadata(&app).unwrap();
        for dir in [&app, &app.join("Game")] {
            let text = fs::read_to_string(dir.join("game.toml")).unwrap();
            let manifest = GameManifest::parse(&text);
            assert_eq!(
                manifest.split_args(),
                [
                    "-lang=en",
                    "-epicuserid=Default-Epic-User",
                    "-epicapp=public"
                ]
            );
            assert_eq!(manifest.working_dir.as_deref(), Some("Binaries"));
            assert_eq!(manifest.launch_env["LOCALE"], "en");
            assert!(!text.contains("private-"));
            assert!(!fs::read_to_string(dir.join(ACQUIRE_MANIFEST_FILENAME))
                .unwrap()
                .contains("private-"));
            assert_eq!(
                fs::read_to_string(dir.join("steam_appid.txt")).unwrap(),
                "101\n"
            );
            assert!(fs::read_to_string(dir.join("steam_registry.tsv"))
                .unwrap()
                .contains(r"apps\101"));
        }
        assert!(!game.join("steam_appid.txt").exists());
        assert!(!game.join("steam_registry.tsv").exists());
        assert_eq!(
            fs::read_to_string(game.join(ACQUIRE_MANIFEST_FILENAME)).unwrap(),
            raw
        );
        opts.bundle_id = Some("org.example.custom".into());
        opts.exe_override = Some("Launcher.exe".into());
        let (_, pinned) = resolve_input(&opts).unwrap();
        assert_eq!(pinned.exe_rel, "Launcher.exe");
        assert_eq!(pinned.bundle_id, "org.example.custom");
    }

    #[test]
    fn ios_target_metadata_matches_apple_sdks() {
        assert_eq!(IosTarget::parse("device"), Some(IosTarget::Device));
        assert_eq!(IosTarget::parse("ios"), Some(IosTarget::Device));
        assert_eq!(IosTarget::parse("sim"), Some(IosTarget::Simulator));
        assert_eq!(IosTarget::parse("ios-sim"), Some(IosTarget::Simulator));
        assert_eq!(IosTarget::parse("bogus"), None);

        assert_eq!(IosTarget::Device.rust_target(), "aarch64-apple-ios");
        assert_eq!(IosTarget::Simulator.rust_target(), "aarch64-apple-ios-sim");
        assert_eq!(
            IosTarget::Device.swift_triple("26.0"),
            "arm64-apple-ios26.0"
        );
        assert_eq!(
            IosTarget::Simulator.swift_triple("26.0"),
            "arm64-apple-ios26.0-simulator"
        );
        assert_eq!(IosTarget::Device.expected_macho_platform_id(), 2);
        assert_eq!(IosTarget::Simulator.expected_macho_platform_id(), 7);
    }

    #[test]
    fn info_plist_and_xcodegen_spec_contain_required_ios_keys() {
        let plist = render_ios_info_plist(
            "Test & Game",
            "TestGame",
            "com.portfactory.test-game",
            "26.0",
            IosTarget::Device,
        );
        assert!(plist.contains("<string>Test &amp; Game</string>"));
        assert!(plist.contains("<key>UILaunchScreen</key>"));
        assert!(plist.contains("<string>arm64</string>"));
        assert!(plist.contains("<string>metal</string>"));
        assert!(plist.contains("<string>iphoneos</string>"));
        assert!(!plist.contains("<key>UIFileSharingEnabled</key>"));
        assert!(!plist.contains("<key>LSSupportsOpeningDocumentsInPlace</key>"));

        let yaml = render_xcodegen_spec(
            "TestGame",
            "com.portfactory.test-game",
            "26.0",
            Path::new("/workspace"),
            &[PathBuf::from("/workspace/out/foo.dll.aot.o")],
            Path::new("/workspace/out/game.toml"),
            Some(Path::new("/workspace/out/Game")),
            Some(Path::new("/workspace/out/ShaderCache")),
            &IosBundleOptions::new(PathBuf::new(), PathBuf::new(), PathBuf::new()),
        );
        assert!(yaml.contains("PRODUCT_BUNDLE_IDENTIFIER: \"com.portfactory.test-game\""));
        assert!(yaml.contains("DEAD_CODE_STRIPPING: YES"));
        assert!(yaml.contains("ENABLE_DEBUG_DYLIB: NO"));
        assert!(yaml.contains(&format!(
            "\"-Wl,{}\"",
            crate::static_aot::builtin_link::FLAGS.join(",")
        )));
        assert!(yaml.contains("foo.dll.aot.o"));
        assert!(yaml.contains("/workspace/out/Licenses\"\n        type: folder"));
        assert!(yaml.contains("aarch64-apple-ios/release"));
        assert!(yaml.contains("INFOPLIST_FILE: \"/workspace/out/Info.plist\""));
        assert!(!yaml.contains("CODE_SIGN_ENTITLEMENTS"));
    }

    #[test]
    fn entitlement_tiers_and_template() {
        let mut opts = IosBundleOptions::new(PathBuf::new(), PathBuf::new(), PathBuf::new());
        assert!(opts.release && !signing::memory(&opts));
        opts.memory_entitlements = true;
        opts.team = Some("TEST".into());
        let spec = |o: &IosBundleOptions| {
            render_xcodegen_spec(
                "Game",
                "org.test.game",
                "26.0",
                Path::new("/workspace"),
                &[],
                Path::new("/out/Game.app/game.toml"),
                Some(Path::new("/out/Game.app/Game")),
                Some(Path::new("/out/Game.app/ShaderCache")),
                o,
            )
        };
        let device = spec(&opts);
        assert!(device.contains("CODE_SIGN_ENTITLEMENTS[sdk=iphoneos*]"));
        assert!(device.contains("DEVELOPMENT_TEAM: \"TEST\""));
        assert!(device.contains("CODE_SIGN_STYLE: Automatic"));
        assert!(device.contains("/out/Game.app/Info.plist"));
        opts.target = IosTarget::Simulator;
        assert!(!spec(&opts).contains("CODE_SIGN_ENTITLEMENTS"));
        #[cfg(target_os = "macos")]
        device::checked(
            Command::new("plutil").arg("-lint").arg(
                Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../ios/PortHost/PortHost.xcodeproj/project.pbxproj"),
            ),
        )
        .unwrap();
    }

    #[test]
    fn clone_fallback_and_failed_publication_preserve_destination() {
        let tmp = TempDirGuard::create_unique("ios-swap").unwrap();
        let app = tmp.path().join("Known.app");
        fs::create_dir(&app).unwrap();
        let file = app.join("payload");
        fs::write(&file, b"original").unwrap();
        let copy = tmp.path().join("copy");
        clone_or_copy(&file, &copy).unwrap();
        fs::write(&copy, b"changed").unwrap();
        clone_or_copy(&file, &copy).unwrap(); // EEXIST forces copy fallback
        assert_eq!(fs::read(&copy).unwrap(), b"original");
        assert!(publish_app(&tmp.path().join("absent"), &app).is_err());
        assert_eq!(fs::read(&file).unwrap(), b"original");
    }

    #[cfg(target_os = "macos")]
    pub(super) fn build_fixture_macho(
        src: &Path,
        out: &Path,
        target: IosTarget,
        min: &str,
        dylib: bool,
        extra: &[&str],
    ) -> Result<()> {
        let sdk = target.sdk_name();
        let has_sdk = Command::new("xcrun")
            .args(["--sdk", sdk, "--show-sdk-path"])
            .output()
            .is_ok_and(|o| o.status.success());
        if has_sdk {
            let mut cmd = Command::new("xcrun");
            cmd.args(["--sdk", sdk, "clang", "-target", &target.swift_triple(min)]);
            if dylib {
                cmd.arg("-dynamiclib");
            }
            cmd.args(extra).arg(src).arg("-o").arg(out);
            device::checked(&mut cmd)?;
            return Ok(());
        }
        // Command Line Tools-only macOS hosts lack the iOS SDKs; emit a real arm64
        // Mach-O and tag its LC_BUILD_VERSION for static Mach-O/codesign checks.
        let mut cmd = Command::new("clang");
        cmd.args(["-arch", "arm64"]);
        if dylib {
            cmd.arg("-dynamiclib");
        }
        cmd.args(extra).arg(src).arg("-o").arg(out);
        device::checked(&mut cmd)?;
        let platform = match target {
            IosTarget::Device => "ios",
            IosTarget::Simulator => "iossim",
        };
        device::checked(
            Command::new("vtool")
                .args(["-set-build-version", platform, min, min, "-replace", "-output"])
                .arg(out)
                .arg(out),
        )?;
        Ok(())
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn verify_loose_device_app_in_place() {
        use crate::win32_db::test_pe_fixture::build_synthetic_pe;
        let tmp = TempDirGuard::create_unique("ios-verify").unwrap();
        let app = tmp.path().join("Fixture.app");
        fs::create_dir_all(app.join("Game")).unwrap();
        let src = tmp.path().join("fixture.c");
        fs::write(&src, "int main(void) {return 0;}").unwrap();
        build_fixture_macho(&src, &app.join("Fixture"), IosTarget::Device, "26.0", false, &[])
            .unwrap();
        let info = render_ios_info_plist(
            "Fixture",
            "Fixture",
            "org.test.fixture",
            "26.0",
            IosTarget::Device,
        );
        crate::bundle_common::stage_licenses(Path::new("../.."), &app).unwrap();
        fs::write(app.join("Info.plist"), &info).unwrap();
        fs::write(app.join("game.toml"), "[app]\nexe = \"Client.exe\"\n").unwrap();
        fs::write(
            app.join("Game/Client.exe"),
            build_synthetic_pe(false, &[0xc3], &[], false),
        )
        .unwrap();
        device::checked(Command::new("codesign").args(["-fs", "-"]).arg(&app)).unwrap();
        let strict = verify_ios_bundle(&app).unwrap();
        assert!(
            strict.codesign_ok && strict.adhoc && !strict.is_ipa,
            "{:?}",
            strict.issues
        );
        assert!(strict.issues.iter().any(|s| s.contains("ad-hoc")));
        assert!(strict.issues.iter().any(|s| s.contains("mobileprovision")));
        #[cfg(target_arch = "aarch64")]
        {
            check_module_payloads(&app, &["client_exe_00001234".into()].into()).unwrap();
            assert!(check_module_payloads(
                &app,
                &["client_exe_00001234".into(), "absent_dll_00005678".into()].into()
            )
            .is_err());
        }
        let offline = verify_with_options(&app, true).unwrap();
        assert!(offline.ok(), "{:?}", offline.issues);
        for name in ["LICENSE-LGPL-2.1", "THIRD_PARTY_NOTICES.md"] {
            let file = app.join("Licenses").join(name);
            let bytes = fs::read(&file).unwrap();
            fs::remove_file(&file).unwrap();
            let report = verify_with_options(&app, true).unwrap();
            assert!(report.issues.iter().any(|issue| issue.contains(name)));
            fs::write(file, bytes).unwrap();
        }
        fs::create_dir_all(app.join("ShaderCache")).unwrap();
        fs::write(app.join("ShaderCache/loose.aw2s"), b"desktop").unwrap();
        assert!(verify_with_options(&app, true)
            .unwrap()
            .issues
            .iter()
            .any(|s| s.contains("macosx27.0.0")));
        fs::remove_file(app.join("ShaderCache/loose.aw2s")).unwrap();
        fs::write(app.join("Game/Client.exe"), b"MZ").unwrap();
        fs::write(
            app.join("Info.plist"),
            crate::static_aot::mark_plist(&info.replace("26.0", "18.0"), 1),
        )
        .unwrap();
        fs::write(
            app.join("game.toml"),
            "[app]\nexe = \"Client.exe\"\n[launch_env]\nTOKEN = \"bad\"",
        )
        .unwrap();
        fs::write(
            app.join(crate::steam_library::ACQUIRE_MANIFEST_FILENAME),
            r#"{"schema_version":1,"store":"steam","app_id":"101","launch_env":{"TOKEN":"bad"}}"#,
        )
        .unwrap();
        let bad = verify_with_options(&app, true).unwrap();
        for word in [
            "signature",
            "PE32+",
            "MinimumOSVersion",
            "launch_env",
            "static AOT",
            "port-acquire-manifest.json",
        ] {
            assert!(
                bad.issues.iter().any(|s| s.contains(word)),
                "{word}: {:?}",
                bad.issues
            );
        }
    }

    #[test]
    fn verify_ios_bundle_catches_macos_binary_and_mtl4a_bloat() {
        let tmp = std::env::temp_dir().join(format!("port-ios-verify-unit-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let app = tmp.join("Bad.app");
        fs::create_dir_all(app.join("Game")).unwrap();
        fs::create_dir_all(app.join("ShaderCache/pso")).unwrap();
        fs::write(
            app.join("Info.plist"),
            render_ios_info_plist(
                "Bad",
                "BadBin",
                "com.portfactory.bad",
                "26.0",
                IosTarget::Device,
            ),
        )
        .unwrap();
        // Synthesize a minimal ARM64 Mach-O header tagged as macOS (platform 1), NOT iOS!
        let mut macho = vec![0u8; 64];
        macho[0..4].copy_from_slice(&0xFEED_FACFu32.to_le_bytes());
        macho[4..8].copy_from_slice(&0x0100_000Cu32.to_le_bytes());
        macho[16..20].copy_from_slice(&1u32.to_le_bytes()); // ncmds = 1
        macho[32..36].copy_from_slice(&0x32u32.to_le_bytes()); // LC_BUILD_VERSION
        macho[36..40].copy_from_slice(&24u32.to_le_bytes());
        macho[40..44].copy_from_slice(&1u32.to_le_bytes()); // PLATFORM_MACOS
        fs::write(app.join("BadBin"), &macho).unwrap();
        fs::write(app.join("ShaderCache/pso/host.mtl4a"), b"bloat").unwrap();

        let rep = verify_ios_bundle(&app).unwrap();
        assert!(!rep.ok());
        assert_eq!(rep.macho_platform_id, 1);
        assert_eq!(rep.host_mtl4a_files, 1);
        assert!(rep.issues.iter().any(|i| i.contains("platform is macOS")));
        assert!(rep
            .issues
            .iter()
            .any(|i| i.contains("missing flat bundle game.toml")));
        assert!(rep
            .issues
            .iter()
            .any(|i| i.contains("Game/ directory is empty")));
        assert!(rep
            .issues
            .iter()
            .any(|i| i.contains("host-specific *.mtl4a")));

        // Also ensure Documents file sharing keys and symlinked Game/ fail verification.
        let bad_plist = render_ios_info_plist(
            "Bad",
            "BadBin",
            "com.portfactory.bad",
            "26.0",
            IosTarget::Device,
        )
        .replace(
            "</dict>",
            "    <key>UIFileSharingEnabled</key>\n    <true/>\n</dict>",
        );
        fs::write(app.join("Info.plist"), bad_plist).unwrap();
        let ext_dir = tmp.join("ExternalGame");
        fs::create_dir_all(&ext_dir).unwrap();
        fs::remove_dir_all(app.join("Game")).unwrap();
        std::os::unix::fs::symlink(&ext_dir, app.join("Game")).unwrap();
        let rep2 = verify_ios_bundle(&app).unwrap();
        assert!(!rep2.ok());
        assert!(rep2
            .issues
            .iter()
            .any(|i| i.contains("Documents file sharing")));
        assert!(rep2.issues.iter().any(|i| i.contains("not a symlink")));
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn copy_dir_recursive_skips_output_bundle_inside_source_dir() {
        let tmp = std::env::temp_dir().join(format!("port-ios-copy-self-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        fs::write(tmp.join("demo.exe"), b"MZ").unwrap();
        let app = tmp.join("Out.app");
        let dst = app.join("Game");
        fs::create_dir_all(&app).unwrap();
        let skip = fs::canonicalize(&app).unwrap();
        copy_dir_recursive(&tmp, &dst, Some(&skip)).unwrap();
        assert!(dst.join("demo.exe").is_file());
        assert!(!dst.join("Out.app").exists());
        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn copy_ios_shader_cache_skips_manifest_pso_and_mtl4a() {
        let tmp = std::env::temp_dir().join(format!("port-ios-sc-trim-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        let src = tmp.join("src");
        let dst = tmp.join("dst");
        fs::create_dir_all(src.join("ir4.0.1-test")).unwrap();
        fs::create_dir_all(src.join("manifest")).unwrap();
        fs::create_dir_all(src.join("pso/pso_manifest")).unwrap();
        fs::write(src.join("ir4.0.1-test/abc.aw2s"), b"ir").unwrap();
        fs::write(src.join("ir4.0.1-test/bad.mtl4a"), b"host").unwrap();
        fs::write(src.join("manifest/raw.dxil"), b"dxil").unwrap();
        fs::write(src.join("pso/pso_manifest/p.bin"), b"pso").unwrap();

        let copied = crate::bundle_common::copy_ios_shader_cache(&src, &dst).unwrap();
        assert_eq!(copied, 1);
        assert!(dst.join("ir4.0.1-test/abc.aw2s").is_file());
        assert!(!dst.join("ir4.0.1-test/bad.mtl4a").exists());
        assert!(!dst.join("manifest").exists());
        assert!(!dst.join("pso").exists());
        let _ = fs::remove_dir_all(&tmp);
    }
}
