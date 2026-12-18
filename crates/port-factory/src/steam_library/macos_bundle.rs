//! One-click macOS `.app` / AOT crate / Metal shader converter (`steam-convert`),
//! framework staging (`libmetalirconverter`, `libdxilconv`, `libMoltenVK`), manifest
//! generation, and native bundle launcher codegen.

use super::acquire_manifest::{
    is_numeric_steam_app_id, load_acquire_manifest_in_dir, sanitize_acquire_manifest_json,
    AcquireManifest, ACQUIRE_MANIFEST_FILENAME,
};
use super::discovery::{
    inspect_game_directory, scan_all_steam_libraries, GameLibrarySource, InstalledGameEntry,
};
use super::html::html_escape;
use super::shader_kit::{BuildTools, ShaderKit};
use super::vdf::apply_post_install;
use crate::aot::{compile_pe_file_to_rust, AotOptions};
use crate::audit_game::detect_v8_or_cohtml_in_game_dir;
use crate::bundle_codesign::record_bundle_signing_receipt;
use crate::bundle_common::{
    codesign_macos_target, copy_game_payload, copy_portable_shader_cache,
    find_or_build_release_binary, generate_macos_runtime_entitlements_plist, otool_install_names,
    resolve_macos_codesign_identity, set_executable_mode, MacOsSignOptions, TempDirGuard,
};
use crate::gpu_shaders::precompile_shaders_for_paths;
use crate::pso_prewarm::{
    default_pso_cache_root, discover_per_game_pso_manifest, discover_per_game_shader_manifest,
    ensure_zero_mtl4a_in_dir, export_portable_pso_bundle, run_pso_prewarm, PsoPrewarmOptions,
};
use crate::scaffold::generate_embeddable_aot_crate;
use crate::scanner::collect_pe_files;
use crate::vfs::WinFs;
use crate::win32_db::Win32Database;
use anyhow::{bail, Context, Result};
use pe_image::Pe;
use port_manifest::GameManifest;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

const BUNDLE_LAUNCHER_TEMPLATE: &str = include_str!("../../assets/bundle_launcher.rs.tmpl");

/// Package only the verified shader outputs and their portable pipeline recipes.
#[derive(Debug, Clone, Default)]
pub struct PrecompiledOptions {
    /// With an explicit v2 PSO manifest, omit this for a recipe-only build.
    /// Rebuilding a historical v1 app requires its original standalone capture.
    pub shader_manifest: Option<PathBuf>,
    pub include_moltenvk: bool,
    pub native: Option<NativePipelines>,
}

/// Which Metal architectures to include alongside the portable shader libraries.
#[derive(Debug, Clone, Copy)]
pub enum NativePipelines {
    Host,
    Family,
}

/// Target conversion format for `steam-convert`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConversionFormat {
    /// Self-contained macOS `.app` bundle with `port-runner`, optional `dxil-metald`,
    /// `steam_appid.txt`, `steam_registry.tsv`, signed ARM64 blocks,
    /// and pre-converted Metal shaders.
    MacOsApp,
    /// Standalone embeddable Rust AOT crate (`Cargo.toml` + `src/lib.rs`).
    AotCrate,
    /// Pre-compiled Metal `.metallib` shader cache only.
    MetalShaders,
}

impl ConversionFormat {
    pub fn parse(s: &str) -> Result<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "app" | "macos" | "macos-app" | "bundle" | "hybrid" => Ok(Self::MacOsApp),
            "aot" | "aot-crate" | "rust" | "crate" => Ok(Self::AotCrate),
            "shaders" | "metal" | "metallib" | "shaders-only" => Ok(Self::MetalShaders),
            other => bail!(
                "unknown conversion format {other:?} (expected: app, aot-crate, or shaders)"
            ),
        }
    }
}

/// Options for one-click converting an installed Steam game or Windows `.exe` directory.
#[derive(Debug, Clone)]
pub struct SteamConvertOptions {
    pub precompiled: Option<PrecompiledOptions>,
    pub vulkan: Option<super::VulkanOptions>,
    pub target: String,
    pub format: ConversionFormat,
    pub output_path: Option<PathBuf>,
    pub precompile_shaders: bool,
    /// Optional cap on embedded shaders to precompile (`None` = convert all discovered shaders).
    pub shader_limit: Option<usize>,
    /// Compile and sign mapped PEs as part of the macOS runner.
    pub emit_static_aot: bool,
    /// Independent prototype Rust source translation limit.
    pub max_aot_functions: usize,
    /// Optional host shader cache root (e.g. `~/Translator/ShaderCache`) whose portable
    /// Tier-1 entries (`ir*`, `manifest/`, `pso/pso_manifest/`, excluding host-specific
    /// `*.mtl4a` archives) are copied into `Contents/Resources/ShaderCache/`.
    pub bundle_shader_cache_from: Option<PathBuf>,
    /// Optional explicit portable PSO manifest directory (`records.p2m` + `blobs/`) to export
    /// into `Contents/Resources/ShaderCache/pso/pso_manifest/`. When `None`, `steam-convert`
    /// auto-discovers `<pso_cache>/pso_manifests/<app_id>` if recorded.
    pub pso_manifest_from: Option<PathBuf>,
    /// When a portable PSO manifest is bundled and `precompile_shaders` is enabled, prewarm
    /// Tier-1 `.aw2s` into the bundle and host `MTL4Archive` into the local host cache
    /// (strictly outside the `.app` bundle).
    pub prewarm_host_pso_cache: bool,
    /// Optional macOS `codesign` signing identity (e.g. `"Developer ID Application: ..."`).
    /// When `None`, falls back to `PORT_CODESIGN_IDENTITY`, else ad-hoc (`"-"`).
    pub codesign_identity: Option<String>,
}

/// Environment inputs used to locate host runtime frameworks when staging an `.app` bundle.
#[derive(Debug, Clone)]
pub struct FrameworkDiscoveryEnv {
    pub home: Option<PathBuf>,
    pub metal_irconverter_dylib: Option<PathBuf>,
    pub aw2_dxilconv: Option<PathBuf>,
    pub port_vulkan_dylib: Option<PathBuf>,
    pub port_moltenvk_dylib: Option<PathBuf>,
    pub moltenvk_dylib: Option<PathBuf>,
    pub vulkan_sdk: Option<PathBuf>,
    /// Include standard macOS system prefixes (`/opt/homebrew/lib`, `/usr/local/lib`,
    /// `/opt/metal-shaderconverter/lib`). Set `false` in isolated unit tests.
    pub include_system_paths: bool,
}

impl Default for FrameworkDiscoveryEnv {
    fn default() -> Self {
        Self {
            home: None,
            metal_irconverter_dylib: None,
            aw2_dxilconv: None,
            port_vulkan_dylib: None,
            port_moltenvk_dylib: None,
            moltenvk_dylib: None,
            vulkan_sdk: None,
            include_system_paths: true,
        }
    }
}

impl FrameworkDiscoveryEnv {
    pub fn from_process_env() -> Self {
        let env_path = |key: &str| {
            std::env::var_os(key)
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
        };
        Self {
            home: env_path("HOME"),
            metal_irconverter_dylib: env_path("METAL_IRCONVERTER_DYLIB"),
            aw2_dxilconv: env_path("AW2_DXILCONV"),
            port_vulkan_dylib: env_path("PORT_VULKAN_DYLIB"),
            port_moltenvk_dylib: env_path("PORT_MOLTENVK_DYLIB"),
            moltenvk_dylib: env_path("MOLTENVK_DYLIB"),
            vulkan_sdk: env_path("VULKAN_SDK"),
            include_system_paths: true,
        }
    }
}

/// Runtime dynamic libraries copied into `<App>.app/Contents/Frameworks/`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StagedFrameworks {
    pub metal_irconverter: Option<PathBuf>,
    pub dxilconv: Option<PathBuf>,
    pub moltenvk: Option<PathBuf>,
}

impl StagedFrameworks {
    pub fn staged_names(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.metal_irconverter.is_some() {
            out.push("libmetalirconverter.dylib");
        }
        if self.dxilconv.is_some() {
            out.push("libdxilconv.dylib");
        }
        if self.moltenvk.is_some() {
            out.push("libMoltenVK.dylib");
        }
        out
    }
}

fn push_unique_path(out: &mut Vec<PathBuf>, candidate: PathBuf) {
    if !candidate.as_os_str().is_empty() && !out.contains(&candidate) {
        out.push(candidate);
    }
}

/// Ordered candidate search paths for `libmetalirconverter.dylib`.
pub fn metal_irconverter_candidates(env: &FrameworkDiscoveryEnv) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(ref p) = env.metal_irconverter_dylib {
        push_unique_path(&mut out, p.clone());
    }
    if let Some(ref home) = env.home {
        push_unique_path(
            &mut out,
            home.join(".local/opt/metal-shaderconverter/lib/libmetalirconverter.dylib"),
        );
    }
    if env.include_system_paths {
        push_unique_path(
            &mut out,
            PathBuf::from("/opt/homebrew/lib/libmetalirconverter.dylib"),
        );
        push_unique_path(
            &mut out,
            PathBuf::from("/usr/local/lib/libmetalirconverter.dylib"),
        );
        push_unique_path(
            &mut out,
            PathBuf::from("/opt/metal-shaderconverter/lib/libmetalirconverter.dylib"),
        );
    }
    out
}

/// Ordered candidate search paths for optional `libdxilconv.dylib` (DX11 SM 4/5 -> DXIL).
pub fn dxilconv_candidates(workspace_root: &Path, env: &FrameworkDiscoveryEnv) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(ref p) = env.aw2_dxilconv {
        push_unique_path(&mut out, p.clone());
    }
    if let Some(ref home) = env.home {
        push_unique_path(&mut out, home.join(".local/lib/libdxilconv.dylib"));
    }
    push_unique_path(
        &mut out,
        workspace_root.join("third_party/DirectXShaderCompiler/build/lib/libdxilconv.dylib"),
    );
    if env.include_system_paths {
        push_unique_path(&mut out, PathBuf::from("/opt/homebrew/lib/libdxilconv.dylib"));
        push_unique_path(&mut out, PathBuf::from("/usr/local/lib/libdxilconv.dylib"));
    }
    out
}

/// Ordered candidate search paths for optional `libMoltenVK.dylib` (Vulkan -> Metal).
pub fn moltenvk_candidates(env: &FrameworkDiscoveryEnv) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(ref p) = env.port_vulkan_dylib {
        push_unique_path(&mut out, p.clone());
    }
    if let Some(ref p) = env.port_moltenvk_dylib {
        push_unique_path(&mut out, p.clone());
    }
    if let Some(ref p) = env.moltenvk_dylib {
        push_unique_path(&mut out, p.clone());
    }
    if env.include_system_paths {
        push_unique_path(
            &mut out,
            PathBuf::from("/opt/homebrew/opt/molten-vk/lib/libMoltenVK.dylib"),
        );
        push_unique_path(
            &mut out,
            PathBuf::from("/opt/homebrew/lib/libMoltenVK.dylib"),
        );
        push_unique_path(&mut out, PathBuf::from("/usr/local/lib/libMoltenVK.dylib"));
    }
    if let Some(ref sdk) = env.vulkan_sdk {
        push_unique_path(&mut out, sdk.join("lib/libMoltenVK.dylib"));
    }
    if let Some(ref home) = env.home {
        push_unique_path(&mut out, home.join(".local/lib/libMoltenVK.dylib"));
        push_unique_path(
            &mut out,
            home.join("Library/Android/sdk/emulator/lib64/vulkan/libMoltenVK.dylib"),
        );
    }
    out
}

/// Returns `true` if `path` starts with a Mach-O or universal/fat Mach-O magic number.
pub fn is_macho_file(path: &Path) -> bool {
    use std::io::Read;
    let Ok(mut f) = fs::File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    if f.read_exact(&mut magic).is_err() {
        return false;
    }
    matches!(
        u32::from_be_bytes(magic),
        0xFEED_FACE
            | 0xCEFA_EDFE
            | 0xFEED_FACF
            | 0xCFFA_EDFE
            | 0xCAFE_BABE
            | 0xBEBA_FECA
            | 0xCAFE_BABF
            | 0xBFBA_BECA
    )
}

/// Parse `(minos, sdk)` version pairs for all `platform MACOS` slices from `vtool -show-build`.
pub fn parse_vtool_macos_versions(stdout: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut in_macos = false;
    let mut cur_minos: Option<String> = None;
    let mut cur_sdk: Option<String> = None;

    let flush = |in_macos: &mut bool,
                 cur_minos: &mut Option<String>,
                 cur_sdk: &mut Option<String>,
                 out: &mut Vec<(String, String)>| {
        if *in_macos {
            if let Some(minos) = cur_minos.take() {
                let sdk = cur_sdk.take().unwrap_or_else(|| minos.clone());
                out.push((minos, sdk));
            }
        }
        *in_macos = false;
        *cur_minos = None;
        *cur_sdk = None;
    };

    for raw_line in stdout.lines() {
        let line = raw_line.trim();
        if line.starts_with("Load command ") || line.ends_with(':') {
            flush(&mut in_macos, &mut cur_minos, &mut cur_sdk, &mut out);
            continue;
        }
        if let Some(rest) = line.strip_prefix("platform ") {
            in_macos = rest.trim().eq_ignore_ascii_case("MACOS");
        } else if in_macos {
            if let Some(rest) = line.strip_prefix("minos ") {
                cur_minos = Some(rest.trim().to_string());
            } else if let Some(rest) = line.strip_prefix("sdk ") {
                cur_sdk = Some(rest.trim().to_string());
            }
        }
    }
    flush(&mut in_macos, &mut cur_minos, &mut cur_sdk, &mut out);
    out
}

pub(super) fn version_major(ver: &str) -> Option<u32> {
    ver.trim().split('.').next()?.parse::<u32>().ok()
}

/// Lower `LC_BUILD_VERSION` macOS `minos` to `14.0` (preserving `sdk`) when a staged dylib
/// was built on a newer beta/host macOS (`minos > 15`, e.g. `27.2`), so the bundle remains
/// portable to other Apple Silicon Macs running macOS 14/15/26+. Also normalizes non-relative
/// dylib install names to `@rpath/<filename>` for clean relocation.
fn normalize_staged_macho_framework(dst: &Path) -> Result<()> {
    #[cfg(not(target_os = "macos"))]
    {
        let _ = dst;
        return Ok(());
    }
    #[cfg(target_os = "macos")]
    {
        if !is_macho_file(dst) {
            return Ok(());
        }
        if let Ok(out) = Command::new("vtool")
            .args(["-show-build", &dst.to_string_lossy()])
            .output()
        {
            if out.status.success() {
                let stdout = String::from_utf8_lossy(&out.stdout);
                let versions = parse_vtool_macos_versions(&stdout);
                if let Some((_, sdk)) = versions
                    .iter()
                    .find(|(minos, _)| version_major(minos).is_some_and(|m| m > 15))
                {
                    let dst_s = dst.to_string_lossy().into_owned();
                    let status = Command::new("vtool")
                        .args([
                            "-set-build-version",
                            "macos",
                            "14.0",
                            sdk.as_str(),
                            "-replace",
                            "-output",
                            &dst_s,
                            &dst_s,
                        ])
                        .status();
                    if let Ok(st) = status {
                        if !st.success() {
                            eprintln!(
                                "warning: vtool failed to lower minos on {} (status {st})",
                                dst.display()
                            );
                        }
                    }
                }
            }
        }

        // Normalize absolute install names (e.g. non-system host library paths) to `@rpath/<filename>`.
        if let Some(fname) = dst.file_name().and_then(|s| s.to_str()) {
            let needs_id_fix = otool_install_names(dst, None).iter().any(|id| {
                id.starts_with('/')
                    && !id.starts_with("/System/")
                    && !id.starts_with("/usr/lib/")
            });
            if needs_id_fix {
                let _ = Command::new("install_name_tool")
                    .args(["-id", &format!("@rpath/{fname}"), &dst.to_string_lossy()])
                    .status();
            }
        }
        Ok(())
    }
}

fn stage_first_existing(candidates: &[PathBuf], dst: &Path) -> Result<Option<PathBuf>> {
    for src in candidates {
        if src.is_file() {
            // Remove any stale destination file or symlink first so re-staging over a read-only
            // copy or dangling symlink never fails.
            if dst.exists() || dst.is_symlink() {
                let _ = fs::remove_file(dst);
            }
            fs::copy(src, dst).with_context(|| {
                format!("copying framework {} -> {}", src.display(), dst.display())
            })?;
            // Ensure staged frameworks are owner-writable and loadable/executable (e.g. Homebrew
            // Cellar dylibs are often 0444/0555, which would block `codesign --force --sign -`).
            set_executable_mode(dst)?;
            normalize_staged_macho_framework(dst)?;
            return Ok(Some(dst.to_path_buf()));
        }
    }
    Ok(None)
}

/// Discover and copy `libmetalirconverter.dylib` and optional `libdxilconv.dylib` /
/// `libMoltenVK.dylib` into `frameworks_dir` using an explicit [`FrameworkDiscoveryEnv`].
pub fn stage_bundle_frameworks_with_env(
    frameworks_dir: &Path,
    workspace_root: &Path,
    env: &FrameworkDiscoveryEnv,
) -> Result<StagedFrameworks> {
    fs::create_dir_all(frameworks_dir)
        .with_context(|| format!("creating {}", frameworks_dir.display()))?;

    let metal_irconverter = stage_first_existing(
        &metal_irconverter_candidates(env),
        &frameworks_dir.join("libmetalirconverter.dylib"),
    )?;
    let dxilconv = stage_first_existing(
        &dxilconv_candidates(workspace_root, env),
        &frameworks_dir.join("libdxilconv.dylib"),
    )?;
    let moltenvk = stage_first_existing(
        &moltenvk_candidates(env),
        &frameworks_dir.join("libMoltenVK.dylib"),
    )?;

    Ok(StagedFrameworks {
        metal_irconverter,
        dxilconv,
        moltenvk,
    })
}

/// Discover and copy host runtime frameworks into `<App>.app/Contents/Frameworks/`.
pub fn stage_bundle_frameworks(
    frameworks_dir: &Path,
    workspace_root: &Path,
) -> Result<StagedFrameworks> {
    let env = FrameworkDiscoveryEnv::from_process_env();
    stage_bundle_frameworks_with_env(frameworks_dir, workspace_root, &env)
}

/// Parameters for generating the native ARM64 `.app` launcher (`Contents/MacOS/<exec_ident>`).
#[derive(Debug, Clone)]
pub struct BundleLauncherConfig<'a> {
    pub clean_title: &'a str,
    /// Storefront identifier (e.g. `Some("steam")`, `Some("epic")`, `Some("gog")`, or `None`).
    pub store: Option<&'a str>,
    pub app_id: &'a str,
    /// Resolved numeric Steam AppID, populated ONLY when the bundle is actually a Steam title.
    /// Non-Steam numeric IDs (e.g. GOG) MUST pass `None` so `STEAM_APPID`/`SteamAppId` are not set.
    pub steam_app_id: Option<&'a str>,
    pub exe_rel: &'a str,
    pub image_base: u64,
    pub size_of_image: u32,
    pub aot_fn_count: usize,
    pub aot_dylib_name: &'a str,
    pub extra_aot_dylibs: &'a [String],
}

// Match MachoPlatform::MacOs for the CPU objects and the linked runner. A
// sealed shader library can impose a newer app requirement via Info.plist.
const RUNNER_MIN_MACOS: &str = "14.0";

/// Generate a valid macOS `Contents/Info.plist` for a self-contained `.app` bundle.
pub fn generate_info_plist(clean_title: &str, exec_ident: &str, build_id: &str) -> String {
    info_plist_for_target(clean_title, exec_ident, build_id, RUNNER_MIN_MACOS)
}

fn info_plist_for_target(clean_title: &str, exec_ident: &str, build_id: &str, min_os: &str) -> String {
    let title_xml = html_escape(clean_title);
    let exec_xml = html_escape(exec_ident);
    let bundle_id = format!(
        "com.portfactory.steam.{}",
        exec_ident.to_ascii_lowercase()
    );
    let version = if build_id.trim().is_empty() {
        "1"
    } else {
        build_id.trim()
    };
    let version_xml = html_escape(version);
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>en</string>
    <key>CFBundleDisplayName</key>
    <string>{title_xml}</string>
    <key>CFBundleExecutable</key>
    <string>{exec_xml}</string>
    <key>CFBundleIconFile</key>
    <string>AppIcon</string>
    <key>CFBundleIdentifier</key>
    <string>{bundle_id}</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>{title_xml}</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>1.0</string>
    <key>CFBundleVersion</key>
    <string>{version_xml}</string>
    <key>LSApplicationCategoryType</key>
    <string>public.app-category.games</string>
    <key>LSMinimumSystemVersion</key>
    <string>{min_os}</string>
    <key>NSHighResolutionCapable</key>
    <true/>
    <key>NSRemovableVolumesUsageDescription</key>
    <string>{title_xml} needs access to the external drive where the app bundle and game files are stored in order to load game assets, shaders, and precompiled code.</string>
</dict>
</plist>
"#
    )
}

/// Inputs for generating a declarative `Contents/Resources/game.toml` inside a macOS `.app` bundle.
#[derive(Debug, Clone)]
pub struct BundleManifestInput<'a> {
    pub display_name: &'a str,
    pub exec_ident: &'a str,
    pub exe_rel: &'a str,
    pub app_id: &'a str,
    pub v8_jitless: bool,
    pub acquire_manifest: Option<&'a AcquireManifest>,
}

fn escape_toml_basic_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

/// Insert optional store-agnostic `[app]` metadata (`store`, `app_id`) into serialized
/// `game.toml` output without duplicating existing keys or perturbing `GameManifest::parse`.
fn inject_app_store_metadata(
    toml: String,
    store: Option<&str>,
    store_app_id: Option<&str>,
) -> String {
    let mut extra = String::new();
    if let Some(s) = store.map(str::trim).filter(|s| !s.is_empty()) {
        if !toml.lines().any(|l| l.trim_start().starts_with("store =")) {
            extra.push_str(&format!("store = \"{}\"\n", escape_toml_basic_str(s)));
        }
    }
    if let Some(id) = store_app_id
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("custom"))
    {
        if !toml.lines().any(|l| l.trim_start().starts_with("app_id =")) {
            extra.push_str(&format!("app_id = \"{}\"\n", escape_toml_basic_str(id)));
        }
    }
    if extra.is_empty() {
        return toml;
    }

    if let Some(app_pos) = toml.find("[app]\n") {
        let after_app = app_pos + "[app]\n".len();
        if let Some(blank_rel) = toml[after_app..].find("\n\n") {
            let insert_at = after_app + blank_rel + 1;
            let mut out = String::with_capacity(toml.len() + extra.len());
            out.push_str(&toml[..insert_at]);
            out.push_str(&extra);
            out.push_str(&toml[insert_at..]);
            return out;
        }
        let mut out = toml;
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&extra);
        return out;
    }

    toml
}

/// Generate a declarative `Contents/Resources/game.toml` manifest from bundle metadata,
/// optional `port-acquire-manifest.json` (any storefront), and V8/Cohtml detection.
pub fn generate_bundle_game_manifest_toml(input: &BundleManifestInput<'_>) -> String {
    let (store, store_app_id, steam_app_id, args) = if let Some(acq) = input.acquire_manifest {
        let store = (!acq.store.trim().is_empty()).then_some(acq.store.trim());
        let app_id = (!acq.app_id.trim().is_empty()
            && !acq.app_id.trim().eq_ignore_ascii_case("custom"))
        .then_some(acq.app_id.trim());
        let steam_id = acq.steam_app_id().map(str::to_string);
        let args = acq.formatted_runtime_args();
        (store, app_id, steam_id, args)
    } else {
        let steam_id = is_numeric_steam_app_id(input.app_id)
            .then(|| input.app_id.trim().to_string());
        (None, None, steam_id, None)
    };

    let base_toml = GameManifest {
        id: Some(input.exec_ident.to_ascii_lowercase()),
        name: Some(input.display_name.to_string()),
        exe: Some(input.exe_rel.to_string()),
        win_dir: Some(format!("C:\\Games\\{}", input.exec_ident)),
        log_name: Some(format!("{}.log", input.exec_ident)),
        steam_app_id,
        aot_dir: Some("AotCache".to_string()),
        preferred_base_retry: Some(false),
        v8_jitless: Some(input.v8_jitless),
        args,
        ..GameManifest::default()
    }
    .to_toml();

    inject_app_store_metadata(base_toml, store, store_app_id)
}

/// Generate the declarative `Contents/Resources/game.toml` manifest for an `.app` bundle.
pub fn generate_game_manifest_toml(
    clean_title: &str,
    exec_ident: &str,
    exe_rel: &str,
    app_id: &str,
) -> String {
    generate_bundle_game_manifest_toml(&BundleManifestInput {
        display_name: clean_title,
        exec_ident,
        exe_rel,
        app_id,
        v8_jitless: false,
        acquire_manifest: None,
    })
}

pub(crate) fn merge_acquire_and_v8_into_curated_manifest(
    curated_toml: &str,
    v8_jitless: bool,
    acquire_manifest: Option<&AcquireManifest>,
) -> String {
    let mut manifest = GameManifest::parse(curated_toml);
    if manifest.v8_jitless.is_none() && v8_jitless {
        manifest.v8_jitless = Some(true);
    }
    let mut store: Option<&str> = None;
    let mut store_app_id: Option<&str> = None;
    if let Some(acq) = acquire_manifest {
        store = (!acq.store.trim().is_empty()).then_some(acq.store.trim());
        store_app_id = (!acq.app_id.trim().is_empty()
            && !acq.app_id.trim().eq_ignore_ascii_case("custom"))
        .then_some(acq.app_id.trim());
        if manifest.args.is_none() {
            manifest.args = acq.formatted_runtime_args();
        }
        if store.is_some() && !acq.is_steam_store() {
            // Explicitly non-Steam acquisition: clear any inherited curated `steam_app_id` so
            // `port-loader` never exports `STEAM_APPID`/`SteamAppId`/`SteamGameId` from `game.toml`.
            manifest.steam_app_id = None;
        } else if let Some(steam_id) = acq.steam_app_id() {
            manifest.steam_app_id = Some(steam_id.to_string());
        }
    }
    inject_app_store_metadata(manifest.to_toml(), store, store_app_id)
}

/// Look up a curated declarative manifest under `<workspace_root>/games/*/game.toml` matching
/// `app_id` (when non-empty and not `"custom"`) or `exe_rel` / executable filename.
///
/// Preserves curated `[runtime]`, `[middleware.*]`, `[dlls]`, `[storage]`, and `[ios]`
/// sections, updates `exe = "..."` to `exe_rel` if the bundled relative path differs, and
/// ensures `aot_dir = "AotCache"` is set.
pub fn find_repo_game_manifest(
    workspace_root: &Path,
    app_id: &str,
    exe_rel: &str,
) -> Option<String> {
    let games_dir = workspace_root.join("games");
    let mut entries: Vec<PathBuf> = fs::read_dir(&games_dir)
        .ok()?
        .flatten()
        .filter_map(|e| {
            let ft = e.file_type().ok()?;
            if ft.is_dir() && !ft.is_symlink() {
                let m = e.path().join("game.toml");
                if m.is_file() {
                    return Some(m);
                }
            }
            None
        })
        .collect();
    entries.sort();

    let want_app_id = (!app_id.trim().is_empty() && !app_id.eq_ignore_ascii_case("custom"))
        .then_some(app_id.trim());
    let want_exe_rel = exe_rel.replace('\\', "/");
    let want_exe_name = Path::new(&want_exe_rel)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(&want_exe_rel);

    let mut matched: Option<GameManifest> = None;
    for manifest_path in entries {
        let Ok(content) = fs::read_to_string(&manifest_path) else {
            continue;
        };
        let parsed = GameManifest::parse(&content);

        let by_id = want_app_id.is_some_and(|want| {
            parsed
                .steam_app_id
                .as_deref()
                .is_some_and(|got| got.eq_ignore_ascii_case(want))
        });
        let by_exe = parsed.exe.as_deref().is_some_and(|got| {
            let got_norm = got.replace('\\', "/");
            let got_name = Path::new(&got_norm)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(&got_norm);
            got_norm.eq_ignore_ascii_case(&want_exe_rel)
                || got_name.eq_ignore_ascii_case(want_exe_name)
        });

        if by_id || by_exe {
            matched = Some(parsed);
            if by_id {
                break;
            }
        }
    }

    let mut manifest = matched?;
    manifest.exe = Some(want_exe_rel);
    if manifest.aot_dir.is_none() {
        manifest.aot_dir = Some("AotCache".to_string());
    }
    Some(manifest.to_toml())
}

fn sanitize_launcher_cache_key(app_id: &str) -> String {
    let cleaned: String = app_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "app".to_string()
    } else {
        cleaned
    }
}

/// Generate the Rust source for the self-contained `.app` launcher binary.
///
/// The launcher resolves `Contents/Frameworks/`, `Contents/Resources/`, and `Contents/MacOS/`
/// relative to `std::env::current_exe()` so double-clicking the `.app` from Finder works with
/// zero developer environment variables set:
/// - Sets `PORT_MANIFEST` when `Contents/Resources/game.toml` exists.
/// - Sets `PORT_AOT_DIR` / `AW2_DLL_AOT_DIR` to `Contents/Resources/AotCache`.
/// - Sets `PORT_SHADERD` / `AW2_SHADERD` when `Contents/MacOS/dxil-metald` exists, and prepends
///   `Contents/MacOS` to `PATH`.
/// - Sets `METAL_IRCONVERTER_DYLIB` when `Contents/Frameworks/libmetalirconverter.dylib` exists.
/// - Sets `AW2_DXILCONV` when `Contents/Frameworks/libdxilconv.dylib` exists.
/// - Sets `PORT_VULKAN_DYLIB` when `Contents/Frameworks/libMoltenVK.dylib` exists.
/// - Sets `STEAM_APPID` / `SteamAppId` / `SteamGameId` ONLY when `steam_app_id` is a valid
///   numeric Steam AppID and `store` is not a non-Steam storefront.
/// - Prepends `Contents/Frameworks` to `DYLD_FALLBACK_LIBRARY_PATH`.
/// - Preserves any explicit developer override already present in the environment.
///
/// Every string value is emitted strictly as a Rust debug-escaped string literal (`{:?}`)
/// via single-pass placeholder expansion so untrusted manifest fields can never inject code
/// or trigger secondary placeholder substitution.
pub fn generate_bundle_launcher_source(cfg: &BundleLauncherConfig<'_>) -> String {
    launcher_source(cfg, "", "", "", 0)
}

fn launcher_source(
    cfg: &BundleLauncherConfig<'_>,
    namespace: &str,
    profile: &str,
    vulkan: &str,
    static_aot_modules: usize,
) -> String {
    let policy = dxil_metal::precompiled::namespace_policy(namespace)
        .map_or("", dxil_metal::CompilerPolicy::as_str);
    let is_non_steam_store = cfg
        .store
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_some_and(|s| !s.eq_ignore_ascii_case("steam"));
    let effective_steam_app_id = if is_non_steam_store {
        ""
    } else {
        cfg.steam_app_id
            .map(str::trim)
            .filter(|id| is_numeric_steam_app_id(id))
            .unwrap_or("")
    };
    let store_display = cfg
        .store
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown");
    let cache_key = sanitize_launcher_cache_key(cfg.app_id);

    let replacements: &[(&str, String)] = &[
        ("__VULKAN_PACKAGE_DEBUG__", format!("{vulkan:?}")),
        ("__SHADER_NAMESPACE_DEBUG__", format!("{namespace:?}")),
        ("__SHADER_COMPILER_DEBUG__", format!("{policy:?}")),
        ("__SHADER_PROFILE_DEBUG__", format!("{profile:?}")),
        ("__CLEAN_TITLE_DEBUG__", format!("{:?}", cfg.clean_title)),
        ("__STORE_DEBUG__", format!("{:?}", store_display)),
        ("__APP_ID_DEBUG__", format!("{:?}", cfg.app_id)),
        (
            "__STEAM_APP_ID_DEBUG__",
            format!("{:?}", effective_steam_app_id),
        ),
        ("__CACHE_KEY_DEBUG__", format!("{:?}", cache_key)),
        ("__EXE_REL_DEBUG__", format!("{:?}", cfg.exe_rel)),
        ("__IMAGE_BASE_HEX__", format!("{:016X}", cfg.image_base)),
        (
            "__SIZE_OF_IMAGE_HEX__",
            format!("{:08X}", cfg.size_of_image),
        ),
        ("__AOT_FN_COUNT__", cfg.aot_fn_count.to_string()),
        ("__STATIC_AOT_MODULES__", static_aot_modules.to_string()),
        (
            "__AOT_DYLIB_NAME_DEBUG__",
            format!("{:?}", cfg.aot_dylib_name),
        ),
        (
            "__EXTRA_AOT_DYLIBS_DEBUG__",
            format!("{:?}", cfg.extra_aot_dylibs),
        ),
    ];

    let mut out = String::with_capacity(BUNDLE_LAUNCHER_TEMPLATE.len() + 256);
    let mut rest = BUNDLE_LAUNCHER_TEMPLATE;
    while let Some(pos) = rest.find("__") {
        out.push_str(&rest[..pos]);
        let after = &rest[pos..];
        if let Some((tok, val)) = replacements.iter().find(|(t, _)| after.starts_with(*t)) {
            out.push_str(val);
            rest = &after[tok.len()..];
        } else {
            out.push_str("__");
            rest = &after[2..];
        }
    }
    out.push_str(rest);
    out
}

/// Wall-clock stage timings recorded while packaging a macOS `.app` bundle.
#[derive(Debug, Clone, Default)]
pub struct BundleStageTimings {
    pub payload_copy_secs: f64,
    pub shader_precompile_secs: f64,
    pub aot_prewarm_secs: f64,
    pub codesign_secs: f64,
    pub total_secs: f64,
}

/// Result of converting a Steam game or Windows application.
#[derive(Debug, Clone)]
pub struct SteamConvertResult {
    pub app_id: String,
    pub store: Option<String>,
    pub game_name: String,
    pub source_dir: PathBuf,
    pub primary_exe: PathBuf,
    pub output_path: PathBuf,
    pub format: ConversionFormat,
    pub win32_readiness_pct: f64,
    pub v8_jitless: bool,
    pub shaders_converted: usize,
    pub shaders_total: usize,
    pub shaders_failed: usize,
    pub pso_recipes_bundled: usize,
    pub host_pso_prewarmed: usize,
    pub registry_keys_seeded: usize,
    pub aot_cache_modules: usize,
    pub static_aot_modules: usize,
    pub aot_prewarm_error: Option<String>,
    pub aot_functions_compiled: usize,
    pub aot_instructions_lowered: usize,
    pub aot_dylib_path: Option<PathBuf>,
    pub standalone_executable: Option<PathBuf>,
    pub staged_frameworks: StagedFrameworks,
    pub vulkan_package: Option<String>,
    pub signing_summary: String,
    pub warnings: Vec<String>,
    pub stage_timings: BundleStageTimings,
}

/// Link the translated objects into a private copy of the CLI, just as
/// PortHost embeds them on iOS. Only the final executable enters the bundle.
fn link_static_runner(
    compiler: &mut Command,
    primary: &Path,
    archive: &Path,
    runner: &Path,
) -> Result<usize> {
    let stage = TempDirGuard::create_unique("port-macos-static-aot")?;
    compiler
        .arg("--emit-static-o")
        .arg(stage.path())
        .args(["--static-platform", "macos"]);
    if let Some(base) = crate::static_aot::preferred_macos_exe_base(primary) {
        println!("static AOT: using high macOS EXE base {base} for {}", primary.display());
        compiler.args(["--static-exe-base", base]);
    }
    let emitted = compiler
        .output()
        .context("running port-runner --emit-static-o")?;
    print!("{}", String::from_utf8_lossy(&emitted.stdout));
    anyhow::ensure!(
        emitted.status.success(),
        "macOS static AOT compilation failed ({}): {}",
        emitted.status,
        String::from_utf8_lossy(&emitted.stderr).trim()
    );
    let objects = crate::static_aot::emitted_objects(stage.path(), primary)?;
    let output = stage.path().join("port-runner");
    // LC_MAIN enters the same CLI as the general runner. Link against the
    // SDK's system frameworks, never a path discovered from the guest.
    let mut link = Command::new("xcrun");
    link.args(["--sdk", "macosx", "clang", "-arch", "arm64"])
        .arg(format!("-mmacosx-version-min={RUNNER_MIN_MACOS}"))
        .arg(format!("-Wl,{}", crate::static_aot::builtin_link::FLAGS.join(",")))
        .args(["-Wl,-e,_port_static_runner_main", "-Wl,-dead_strip"])
        .args(&objects)
        .arg(archive)
        .args(["-lz", "-liconv", "-lobjc"]);
    for framework in [
        "AppKit", "AudioToolbox", "CoreAudio", "CoreFoundation", "CoreGraphics",
        "CoreHaptics", "CoreMedia", "CoreText", "CoreVideo", "Foundation",
        "GameController", "IOKit", "ImageIO", "Metal", "QuartzCore", "Security",
        "VideoToolbox",
    ] {
        link.arg("-framework").arg(framework);
    }
    let result = link.arg("-o").arg(&output).output().context("linking the static macOS runner")?;
    anyhow::ensure!(
        result.status.success(),
        "static macOS runner link failed ({}): {}",
        result.status,
        String::from_utf8_lossy(&result.stderr).trim()
    );
    let linked = crate::static_aot::linked_modules(&output)?;
    crate::static_aot::check_count(linked, objects.len())?;
    fs::copy(output, runner).context("installing the linked macOS runner")?;
    Ok(linked)
}

fn summarize_prewarm_failure(status: std::process::ExitStatus, stdout: &[u8], stderr: &[u8]) -> String {
    let stderr_s = String::from_utf8_lossy(stderr);
    let stdout_s = String::from_utf8_lossy(stdout);
    let pick_lines = |text: &str| -> String {
        let lines: Vec<&str> = text
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect();
        if lines.is_empty() {
            String::new()
        } else {
            let start = lines.len().saturating_sub(3);
            lines[start..].join(" | ")
        }
    };
    let detail = {
        let err_part = pick_lines(&stderr_s);
        if !err_part.is_empty() {
            err_part
        } else {
            pick_lines(&stdout_s)
        }
    };
    if detail.is_empty() {
        format!("port-runner --prewarm-aot exited with {status}")
    } else {
        format!("port-runner --prewarm-aot exited with {status}: {detail}")
    }
}

/// Resolve a target (`AppID` like `2357570`, game name like `Overwatch`, `steam`, or path)
/// to an [`InstalledGameEntry`] and convert it in one click to the requested format.
pub fn convert_steam_game(
    workspace_root: &Path,
    opts: &SteamConvertOptions,
) -> Result<SteamConvertResult> {
    convert_game(&BuildTools::Workspace(workspace_root), None, opts)
}

/// Package a local game or rebuild an app using explicitly selected, trusted kit tools.
/// No checkout, host library scan or implicit shader captures participate in this build.
pub fn convert_steam_game_with_kit(
    dir: &Path,
    manifest: Option<&Path>,
    opts: &SteamConvertOptions,
) -> Result<SteamConvertResult> {
    anyhow::ensure!(
        opts.format == ConversionFormat::MacOsApp && (opts.precompiled.is_some() || opts.vulkan.is_some()),
        "--shader-kit requires a sealed app (--precompiled-shaders, --vulkan-store or --vulkan-capture)"
    );
    anyhow::ensure!(
        opts.max_aot_functions == 0,
        "--shader-kit requires --max-fns 0"
    );
    anyhow::ensure!(
        !opts
            .precompiled
            .as_ref()
            .is_some_and(|p| p.include_moltenvk),
        "--with-moltenvk searches the host. Use explicit direct Vulkan inputs with --shader-kit"
    );
    let out = opts
        .output_path
        .as_deref()
        .context("--shader-kit requires --out NEW.app")?;
    anyhow::ensure!(
        out.extension().is_some_and(|s| s == "app"),
        "expected --out NEW.app"
    );
    anyhow::ensure!(!out.is_symlink(), "use a new output for --shader-kit");
    let kit = ShaderKit::open(dir)?;
    dxil_metal::precompiled::ensure_outside_bundle(&kit.root, out)?;
    convert_game(&BuildTools::Kit(&kit), manifest, opts)
}

fn convert_game(
    tools: &BuildTools<'_>,
    explicit_manifest: Option<&Path>,
    opts: &SteamConvertOptions,
) -> Result<SteamConvertResult> {
    let workspace_root = tools.root();
    let sealed = opts.precompiled.is_some() || opts.vulkan.is_some();
    if opts.format == ConversionFormat::MacOsApp
        && !sealed
        && (dxil_metal::CompilerPolicy::from_env()? != dxil_metal::CompilerPolicy::Msc
            || std::env::var_os("PORT_SHADER_SELECTION").is_some())
    {
        bail!("development apps bundle the MSC runtime. Use --precompiled-shaders with the captured requests and recipes to package a native or mixed compiler");
    }
    if sealed
        && (opts.format != ConversionFormat::MacOsApp
            || !opts.precompile_shaders
            || opts.shader_limit.is_some()
            || opts.bundle_shader_cache_from.is_some()
            || !opts.prewarm_host_pso_cache)
    {
        bail!("precompiled packaging requires app output and full replay. Omit --no-shaders, --shader-limit, --bundle-shader-cache and --no-host-pso-prewarm");
    }
    if opts.vulkan.is_some() {
        anyhow::ensure!(
            !opts
                .precompiled
                .as_ref()
                .is_some_and(|p| p.include_moltenvk),
            "--with-moltenvk searches the host. Use only --moltenvk FILE for a Vulkan package"
        );
        anyhow::ensure!(
            opts.precompiled.is_some() || opts.pso_manifest_from.is_none(),
            "add --precompiled-shaders to include a Direct3D --pso-manifest"
        );
    }
    let (report, db) = match tools {
        BuildTools::Workspace(root) => (
            scan_all_steam_libraries(root)?,
            Win32Database::from_workspace_src(root)?,
        ),
        BuildTools::Kit(_) => (
            Default::default(),
            Win32Database::from_tsv(include_str!("../../../../db/win32_apis.tsv"))?,
        ),
    };

    // An existing development app supplies both its game payload and exact captures.
    // Rebuild in a new destination, applying the same manifest and signing rules as a fresh port.
    let mut precompiled = opts.precompiled.clone();
    if let Some(profile) = precompiled.as_mut() {
        profile.include_moltenvk |= opts.vulkan.is_some();
    }
    let mut pso_manifest_from = opts.pso_manifest_from.clone();
    let mut source_game = None;
    let mut source_name = None;
    let mut source_manifest = None;
    let mut target = opts.target.trim().to_owned();
    if matches!(tools, BuildTools::Kit(_)) {
        target = Path::new(&target)
            .canonicalize()
            .context("--shader-kit needs a local PE, game directory or .app path")?
            .into_os_string()
            .into_string()
            .map_err(|_| anyhow::anyhow!("expected UTF-8 game path"))?;
    }
    if sealed {
        let app = Path::new(&target);
        if app.extension().is_some_and(|s| s == "app") && app.is_dir() {
            anyhow::ensure!(
                explicit_manifest.is_none(),
                "a source app supplies its own game.toml. Omit --manifest"
            );
            let resources = app.canonicalize()?.join("Contents/Resources");
            let game = resources.join("Game").canonicalize()?;
            let text = fs::read_to_string(resources.join("game.toml"))?;
            let manifest = GameManifest::parse(&text);
            let exe = match tools {
                BuildTools::Kit(_) => super::shader_kit::manifest_target(&game, &manifest)?.1,
                BuildTools::Workspace(_) => game
                    .join(
                        manifest
                            .exe
                            .as_ref()
                            .context("bundle manifest has no exe")?,
                    )
                    .canonicalize()?,
            };
            anyhow::ensure!(
                exe.starts_with(&game) && exe.is_file(),
                "expected a bundled game executable"
            );
            target = exe.to_string_lossy().into_owned();
            source_game = Some(game);
            source_name = manifest.name;
            source_manifest = Some(text);
            if let Some(profile) = precompiled.as_mut() {
                let capture = resources.join("ShaderCache");
                if dxil_metal::precompiled::macos_inventory_required(&capture)? {
                    let source = dxil_metal::precompiled::Bundle::verify(&capture)
                        .context("verifying the source app shader inventory")?;
                    if profile.shader_manifest.is_none() {
                        profile.shader_manifest = source.standalone_manifest();
                    }
                    anyhow::ensure!(
                        source.requests == 0 || profile.shader_manifest.is_some(),
                        "v1 apps omit records.aw2m. Pass --shader-manifest DIR with the original capture"
                    );
                    eprintln!(
                        "source inventory records {} standalone requests and {} recipes. The rebuilt app covers the supplied captures",
                        source.requests, source.recipes
                    );
                } else if capture.join("manifest/records.aw2m").try_exists()? {
                    profile
                        .shader_manifest
                        .get_or_insert_with(|| capture.join("manifest"));
                }
                pso_manifest_from
                    .get_or_insert_with(|| capture.join(dxil_metal::precompiled::RECIPES));
            }
        } else if let Some(file) = explicit_manifest {
            let text = fs::read_to_string(file)
                .with_context(|| format!("reading --manifest {}", file.display()))?;
            let manifest = GameManifest::parse(&text);
            let (game, exe) = super::shader_kit::manifest_target(app, &manifest)?;
            target = exe
                .to_str()
                .context("expected UTF-8 executable path")?
                .to_owned();
            source_game = Some(game);
            source_name = manifest.name;
            source_manifest = Some(text);
        } else if matches!(tools, BuildTools::Kit(_)) {
            eprintln!("generating game.toml without checkout defaults. Pass --manifest FILE for game-specific settings");
        }
    }
    if matches!(tools, BuildTools::Kit(_)) && precompiled.is_some() {
        anyhow::ensure!(
            pso_manifest_from.is_some(),
            "--shader-kit needs --pso-manifest DIR for Direct3D or a source app"
        );
    }
    let q = target.as_str();
    let q_lower = q.to_ascii_lowercase();
    let mut warnings: Vec<String> = Vec::new();
    let mut acquire_manifest: Option<AcquireManifest> = None;

    let mut resolved_entry = if let Some(found) = report.installed_games.iter().find(|g| {
        g.app_id.eq_ignore_ascii_case(q)
            || g.name.to_ascii_lowercase().contains(&q_lower)
            || (q_lower == "steam" && g.app_id == "steam-client-win64")
    }) {
        found.clone()
    } else {
        let p = PathBuf::from(q);
        if !p.exists() {
            bail!(
                "target {q:?} not found in installed Steam/CrossOver/Heroic libraries and path does not exist.\nRun `port-factory steam-scan` to list installed & owned games, or `port-factory steam-download <appid>` first."
            );
        }
        let dir = if let Some(game) = source_game {
            game
        } else if p.is_file() {
            p.parent().unwrap_or(Path::new(".")).to_path_buf()
        } else {
            p.clone()
        };
        match load_acquire_manifest_in_dir(&dir) {
            Ok(Some(acq)) => {
                acquire_manifest = Some(acq);
            }
            Ok(None) => {}
            Err(e) => {
                let msg = format!(
                    "failed to parse {}/{ACQUIRE_MANIFEST_FILENAME}: {e:#}",
                    dir.display()
                );
                eprintln!("warning: {msg}");
                warnings.push(msg);
            }
        }
        let default_name = source_name.unwrap_or_else(|| dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("ConvertedGame")
            .to_string());
        let (init_app_id, init_name, init_build_id, init_source) =
            if let Some(ref acq) = acquire_manifest {
                let id = if acq.app_id.is_empty() {
                    "custom".to_string()
                } else {
                    acq.app_id.clone()
                };
                let title = acq.title.clone().unwrap_or(default_name);
                let ver = acq
                    .version
                    .clone()
                    .unwrap_or_else(|| "local".to_string());
                let src = match acq.store.as_str() {
                    "epic" => GameLibrarySource::HeroicEpic,
                    "steam" => GameLibrarySource::PortFactoryLibrary,
                    _ => GameLibrarySource::MacOsSteam,
                };
                (id, title, ver, src)
            } else {
                (
                    "custom".to_string(),
                    default_name,
                    "local".to_string(),
                    GameLibrarySource::MacOsSteam,
                )
            };
        let mut entry = inspect_game_directory(
            &init_app_id,
            &init_name,
            init_source,
            &dir,
            0,
            &init_build_id,
            "Windows",
            &db,
        )?;
        if p.is_file() {
            entry.primary_exe = Some(p);
        } else if let Some(ref acq) = acquire_manifest {
            if let Some(ref rel_exe) = acq.executable {
                let cand = dir.join(rel_exe);
                if cand.is_file() {
                    entry.primary_exe = Some(cand);
                }
            }
        }
        entry
    };

    // Also pick up `port-acquire-manifest.json` when the install was matched via library scan.
    if acquire_manifest.is_none() {
        match load_acquire_manifest_in_dir(&resolved_entry.install_dir) {
            Ok(Some(acq)) => {
                if (resolved_entry.app_id.is_empty()
                    || resolved_entry.app_id.eq_ignore_ascii_case("custom"))
                    && !acq.app_id.is_empty()
                {
                    resolved_entry.app_id = acq.app_id.clone();
                }
                if (resolved_entry.build_id.is_empty()
                    || resolved_entry.build_id == "local"
                    || resolved_entry.build_id == "0")
                    && acq.version.is_some()
                {
                    resolved_entry.build_id = acq.version.clone().unwrap_or_default();
                }
                if let Some(ref rel_exe) = acq.executable {
                    let cand = resolved_entry.install_dir.join(rel_exe);
                    if cand.is_file() {
                        resolved_entry.primary_exe = Some(cand);
                    }
                }
                acquire_manifest = Some(acq);
            }
            Ok(None) => {}
            Err(e) => {
                let msg = format!(
                    "failed to parse {}/{ACQUIRE_MANIFEST_FILENAME}: {e:#}",
                    resolved_entry.install_dir.display()
                );
                eprintln!("warning: {msg}");
                warnings.push(msg);
            }
        }
    }

    if let Some(ref acq) = acquire_manifest {
        if acq.had_unredacted_secrets {
            let msg = format!(
                "{ACQUIRE_MANIFEST_FILENAME} contained unredacted auth/secret launch flags (stripped from generated game.toml and bundled manifest copies)"
            );
            eprintln!("warning: {msg}");
            warnings.push(msg);
        }
    }

    // An explicit or rebaked kit manifest is kept verbatim. Make the launcher
    // and post-install use the same Steam identity, including for a local PE.
    if matches!(tools, BuildTools::Kit(_)) {
        if let Some(id) = source_manifest
            .as_deref()
            .and_then(|s| GameManifest::parse(s).steam_app_id)
            .filter(|id| is_numeric_steam_app_id(id))
        {
            anyhow::ensure!(
                acquire_manifest
                    .as_ref()
                    .is_none_or(|a| a.steam_app_id() == Some(id.as_str())),
                "game.toml Steam AppID conflicts with {ACQUIRE_MANIFEST_FILENAME}"
            );
            resolved_entry.app_id = id;
        }
    }

    let store_label = acquire_manifest
        .as_ref()
        .map(|a| a.store.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| {
            is_numeric_steam_app_id(&resolved_entry.app_id).then(|| "steam".to_string())
        });
    let resolved_steam_app_id: Option<&str> = if let Some(ref acq) = acquire_manifest {
        acq.steam_app_id()
    } else {
        is_numeric_steam_app_id(&resolved_entry.app_id).then_some(resolved_entry.app_id.trim())
    };

    let primary_exe = resolved_entry.primary_exe.clone().ok_or_else(|| {
        anyhow::anyhow!(
            "no Windows .exe found in {} (game may be a macOS-only install; use `steam-download {}` to fetch the Windows x64 depot)",
            resolved_entry.install_dir.display(),
            resolved_entry.app_id
        )
    })?;
    if let BuildTools::Kit(kit) = tools {
        let game = resolved_entry.install_dir.canonicalize()?;
        anyhow::ensure!(
            primary_exe.is_file() && primary_exe.canonicalize()?.starts_with(&game),
            "expected a primary executable inside the copied game directory"
        );
        for src in kit
            .input_dirs()
            .into_iter()
            .chain(pso_manifest_from.as_deref())
            .chain(
                precompiled
                    .as_ref()
                    .and_then(|p| p.shader_manifest.as_deref()),
            )
        {
            anyhow::ensure!(
                !src.canonicalize()?.starts_with(&game),
                "keep the shader kit and captures outside the copied game directory: {}",
                src.display()
            );
        }
    }

    let mut clean_title: String = resolved_entry
        .name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == ' ' || *c == '-' || *c == '_')
        .collect::<String>()
        .trim()
        .to_string();
    if clean_title.is_empty() {
        clean_title = "ConvertedGame".to_string();
    }
    let mut exec_ident: String = clean_title
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect();
    if exec_ident.is_empty() {
        exec_ident = "ConvertedGame".to_string();
    }

    let shader_limit = opts.shader_limit.unwrap_or(usize::MAX);

    match opts.format {
        ConversionFormat::AotCrate => {
            let out_dir = opts.output_path.clone().unwrap_or_else(|| {
                workspace_root
                    .join("target/converted")
                    .join(format!("{}-aot", exec_ident.to_ascii_lowercase()))
            });
            let crate_name = format!("{}_aot", exec_ident.to_ascii_lowercase());
            let summary = generate_embeddable_aot_crate(
                &primary_exe,
                &out_dir,
                Some(&crate_name),
                &db,
            )?;
            let post = apply_post_install(
                &resolved_entry.install_dir,
                resolved_steam_app_id.unwrap_or("0"),
                &out_dir,
            )?;
            Ok(SteamConvertResult {
                app_id: resolved_entry.app_id.clone(),
                store: store_label,
                game_name: resolved_entry.name.clone(),
                source_dir: resolved_entry.install_dir.clone(),
                primary_exe,
                output_path: out_dir,
                format: ConversionFormat::AotCrate,
                win32_readiness_pct: resolved_entry.readiness_pct(),
                v8_jitless: detect_v8_or_cohtml_in_game_dir(&resolved_entry.install_dir),
                shaders_converted: 0,
                shaders_total: 0,
                shaders_failed: 0,
                pso_recipes_bundled: 0,
                host_pso_prewarmed: 0,
                registry_keys_seeded: post.registry_entries.len(),
                aot_cache_modules: 0,
                static_aot_modules: 0,
                aot_prewarm_error: None,
                aot_functions_compiled: summary.function_count,
                aot_instructions_lowered: summary.lowered_instructions,
                aot_dylib_path: None,
                standalone_executable: None,
                staged_frameworks: StagedFrameworks::default(),
                vulkan_package: None,
                signing_summary: String::new(),
                warnings,
                stage_timings: BundleStageTimings::default(),
            })
        }
        ConversionFormat::MetalShaders => {
            let out_dir = opts.output_path.clone().unwrap_or_else(|| {
                workspace_root
                    .join("target/converted")
                    .join(format!("{}-shaders", exec_ident.to_ascii_lowercase()))
            });
            let stats = precompile_shaders_for_paths(
                std::slice::from_ref(&resolved_entry.install_dir),
                Some(out_dir.clone()),
                shader_limit,
            )?;
            Ok(SteamConvertResult {
                app_id: resolved_entry.app_id.clone(),
                store: store_label,
                game_name: resolved_entry.name.clone(),
                source_dir: resolved_entry.install_dir.clone(),
                primary_exe,
                output_path: out_dir,
                format: ConversionFormat::MetalShaders,
                win32_readiness_pct: resolved_entry.readiness_pct(),
                v8_jitless: detect_v8_or_cohtml_in_game_dir(&resolved_entry.install_dir),
                shaders_converted: stats.active_wave32_converted,
                shaders_total: stats.active_wave32_exports,
                shaders_failed: stats.active_wave32_failed,
                pso_recipes_bundled: 0,
                host_pso_prewarmed: 0,
                registry_keys_seeded: 0,
                aot_cache_modules: 0,
                static_aot_modules: 0,
                aot_prewarm_error: None,
                aot_functions_compiled: 0,
                aot_instructions_lowered: 0,
                aot_dylib_path: None,
                standalone_executable: None,
                staged_frameworks: StagedFrameworks::default(),
                vulkan_package: None,
                signing_summary: String::new(),
                warnings,
                stage_timings: BundleStageTimings {
                    shader_precompile_secs: stats.elapsed_secs,
                    total_secs: stats.elapsed_secs,
                    ..BundleStageTimings::default()
                },
            })
        }
        ConversionFormat::MacOsApp => {
            let out_app = opts.output_path.clone().unwrap_or_else(|| {
                workspace_root
                    .join("target/converted")
                    .join(format!("{clean_title}.app"))
            });
            dxil_metal::precompiled::ensure_unsealed_destination(&out_app)?;
            let stage = if sealed {
                // The staging directory is a sibling of the output. Keep it
                // outside the tree about to be copied, including for raw PEs.
                dxil_metal::precompiled::ensure_outside_bundle(
                    &resolved_entry.install_dir,
                    &out_app,
                )?;
                for src in precompiled
                    .iter()
                    .flat_map(|p| &p.shader_manifest)
                    .chain(&pso_manifest_from)
                {
                    dxil_metal::precompiled::ensure_outside_bundle(src, &out_app)?;
                }
                if let Some(vulkan) = &opts.vulkan {
                    vulkan.check_paths(&resolved_entry.install_dir, &out_app)?;
                }
                anyhow::ensure!(
                    !out_app.try_exists()?,
                    "choose a new output for a precompiled app: {}",
                    out_app.display()
                );
                Some(TempDirGuard::beside(&out_app)?)
            } else {
                anyhow::ensure!(
                    !out_app
                        .join("Contents/Resources/ShaderCache")
                        .join(dxil_metal::precompiled::INDEX)
                        .exists(),
                    "choose a separate destination for a development build"
                );
                None
            };
            let destination = match &stage {
                Some(s) => s.path().join(out_app.file_name().context("missing app name")?),
                None => out_app.clone(),
            };
            let mut result = package_macos_game_bundle(
                tools,
                &resolved_entry,
                &primary_exe,
                &clean_title,
                &exec_ident,
                &destination,
                precompiled.as_ref(),
                opts.vulkan.as_ref(),
                source_manifest,
                opts.precompile_shaders,
                shader_limit,
                opts.emit_static_aot,
                opts.max_aot_functions,
                opts.bundle_shader_cache_from.as_deref(),
                pso_manifest_from.as_deref(),
                opts.prewarm_host_pso_cache,
                opts.codesign_identity.as_deref(),
                acquire_manifest.as_ref(),
                store_label,
                warnings,
                &db,
            )?;
            if stage.is_some() {
                let report = super::verify::verify_app_bundle(&destination)?;
                anyhow::ensure!(
                    report.passed(),
                    "precompiled bundle verification failed: {}",
                    super::verify::format_bundle_verify_report(&report)
                );
                if let Some(profile) = &precompiled {
                    super::precompiled::verify_launch(
                        result
                            .standalone_executable
                            .as_deref()
                            .context("missing staged launcher")?,
                        result.pso_recipes_bundled,
                        profile.native.is_some(),
                    )?;
                }
                fs::rename(&destination, &out_app)?;
                for file in [
                    &mut result.standalone_executable,
                    &mut result.aot_dylib_path,
                    &mut result.staged_frameworks.moltenvk,
                ]
                .into_iter()
                .flatten()
                {
                    if let Ok(rel) = file.strip_prefix(&destination) {
                        *file = out_app.join(rel);
                    }
                }
                result.output_path = out_app;
            }
            Ok(result)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn package_macos_game_bundle(
    tools: &BuildTools<'_>,
    entry: &InstalledGameEntry,
    primary_exe: &Path,
    clean_title: &str,
    exec_ident: &str,
    out_app: &Path,
    precompiled: Option<&PrecompiledOptions>,
    vulkan: Option<&super::VulkanOptions>,
    source_manifest: Option<String>,
    precompile_shaders: bool,
    shader_limit: usize,
    emit_static_aot: bool,
    max_aot_functions: usize,
    bundle_shader_cache_from: Option<&Path>,
    pso_manifest_from: Option<&Path>,
    prewarm_host_pso_cache: bool,
    codesign_identity: Option<&str>,
    acquire_manifest: Option<&AcquireManifest>,
    store_label: Option<String>,
    mut warnings: Vec<String>,
    db: &Win32Database,
) -> Result<SteamConvertResult> {
    let t_total = Instant::now();
    let workspace_root = tools.root();
    let sealed = precompiled.is_some() || vulkan.is_some();
    // Without prototype Rust translation the launcher still needs the image layout.
    // Validate the selected PE before copying a game or building its shaders.
    let image_layout = if max_aot_functions == 0 {
        let pe_bytes = fs::read(primary_exe)
            .with_context(|| format!("reading primary PE {}", primary_exe.display()))?;
        let pe = Pe::parse(&pe_bytes)
            .with_context(|| format!("parsing primary PE {}", primary_exe.display()))?;
        Some((pe.headers.image_base, pe.headers.size_of_image))
    } else {
        None
    };
    let mut stage_timings = BundleStageTimings::default();
    let resolved_sign_identity = resolve_macos_codesign_identity(codesign_identity)?;
    let sign_opts = MacOsSignOptions::for_identity(&resolved_sign_identity);

    let contents_dir = out_app.join("Contents");
    let macos_dir = contents_dir.join("MacOS");
    let frameworks_dir = contents_dir.join("Frameworks");
    let resources_dir = contents_dir.join("Resources");
    let shader_cache_dir = resources_dir.join("ShaderCache");
    let aot_cache_dir = resources_dir.join("AotCache");
    let aot_dir = resources_dir.join("AOT");
    let symbols_dir = resources_dir.join("symbols");

    // Clean stale Mach-O binaries, frameworks, AOT cache, and signatures before repacking so
    // updated game builds and new runtimes never inherit obsolete artifacts.
    let _ = fs::remove_dir_all(contents_dir.join("_CodeSignature"));
    let _ = fs::remove_dir_all(&macos_dir);
    let _ = fs::remove_dir_all(&frameworks_dir);
    let _ = fs::remove_dir_all(&aot_cache_dir);
    fs::create_dir_all(&macos_dir)?;
    fs::create_dir_all(&frameworks_dir)?;
    fs::create_dir_all(&resources_dir)?;
    fs::create_dir_all(&shader_cache_dir)?;
    fs::create_dir_all(&aot_cache_dir)?;
    fs::create_dir_all(&aot_dir)?;
    fs::create_dir_all(&symbols_dir)?;

    let exe_rel = primary_exe
        .strip_prefix(&entry.install_dir)
        .unwrap_or_else(|_| Path::new(primary_exe.file_name().unwrap_or_default()))
        .to_string_lossy()
        .replace('\\', "/");

    // 1. Extract AppIcon.icns from the PE .rsrc section if available
    let icon_icns = resources_dir.join("AppIcon.icns");
    let extract_icon_py = workspace_root.join("tools/extract_pe_icon.py");
    if matches!(tools, BuildTools::Workspace(_)) && extract_icon_py.is_file() {
        let _ = Command::new("python3")
            .arg(&extract_icon_py)
            .arg(primary_exe)
            .arg(&icon_icns)
            .status();
    }

    // 2. Write Info.plist
    let min_os = if sealed {
        dxil_metal::compiler::DEFAULT_MIN_MACOS
    } else {
        RUNNER_MIN_MACOS
    };
    let info_plist = info_plist_for_target(clean_title, exec_ident, &entry.build_id, min_os);
    fs::write(contents_dir.join("Info.plist"), &info_plist)?;

    // 3. Copy or build lightweight universal `port-runner` (zero game-specific shards) and `dxil-metald`
    let (loader_bin, static_host) = if emit_static_aot {
        let (runner, archive) = tools.static_runner_inputs()?;
        (runner, Some(archive))
    } else if sealed {
        (tools.release_binary("port-runner")?, None)
    } else {
        (find_or_build_release_binary(workspace_root, "port-runner")?, None)
    };
    let dst_runner = macos_dir.join("port-runner");
    fs::copy(&loader_bin, &dst_runner)?;
    if !sealed {
        let helper = find_or_build_release_binary(workspace_root, "dxil-metald")?;
        fs::copy(helper, macos_dir.join("dxil-metald"))?;
    }

    // Detect V8 / Cohtml / CEF using the exact same rules as `audit-game`.
    let v8_jitless = detect_v8_or_cohtml_in_game_dir(&entry.install_dir);

    // Resolve whether this bundle actually belongs to Steam (never treat non-Steam numeric IDs
    // such as GOG product IDs as Steam AppIDs for `steam_appid.txt` or launcher env vars).
    let resolved_steam_app_id: Option<&str> = if let Some(acq) = acquire_manifest {
        acq.steam_app_id()
    } else {
        is_numeric_steam_app_id(&entry.app_id).then_some(entry.app_id.trim())
    };

    // Sanitize and mirror `port-acquire-manifest.json` into `Contents/Resources/` when present
    // and valid so no unredacted auth/secret launch flags are ever packaged into the `.app`.
    let src_acquire_manifest = entry.install_dir.join(ACQUIRE_MANIFEST_FILENAME);
    let dst_acquire_manifest = resources_dir.join(ACQUIRE_MANIFEST_FILENAME);
    let mut sanitized_acquire_manifest_json: Option<String> = None;
    if acquire_manifest.is_some() && src_acquire_manifest.is_file() {
        let raw = fs::read_to_string(&src_acquire_manifest)
            .with_context(|| format!("reading {}", src_acquire_manifest.display()))?;
        let (_, sanitized) = sanitize_acquire_manifest_json(&raw)
            .with_context(|| format!("sanitizing {}", src_acquire_manifest.display()))?;
        fs::write(&dst_acquire_manifest, &sanitized).with_context(|| {
            format!("writing sanitized {}", dst_acquire_manifest.display())
        })?;
        sanitized_acquire_manifest_json = Some(sanitized);
    } else if dst_acquire_manifest.exists() {
        let _ = fs::remove_file(&dst_acquire_manifest);
    }

    // Write declarative per-game manifest (`Contents/Resources/game.toml`), adopting any curated
    // repo manifest under `games/<id>/game.toml` (e.g. `builtin_overrides`) when available,
    // while honoring `port-acquire-manifest.json` metadata and `audit-game`'s `v8_jitless` check.
    let manifest_path = resources_dir.join("game.toml");
    let display_name = acquire_manifest
        .and_then(|a| a.title.as_deref())
        .unwrap_or(clean_title);
    // When rebaking an app, replay the exact settings that produced its capture.
    // In particular, repository defaults can change the utility rounding mode.
    let rebaking = source_manifest.is_some();
    let manifest_toml = source_manifest
        .or_else(|| {
            let BuildTools::Workspace(workspace_root) = tools else {
                return None;
            };
            find_repo_game_manifest(
                workspace_root,
                resolved_steam_app_id.unwrap_or("custom"),
                &exe_rel,
            )
            .map(|curated| {
                merge_acquire_and_v8_into_curated_manifest(&curated, v8_jitless, acquire_manifest)
            })
    })
    .unwrap_or_else(|| {
        generate_bundle_game_manifest_toml(&BundleManifestInput {
            display_name,
            exec_ident,
            exe_rel: &exe_rel,
            app_id: &entry.app_id,
            v8_jitless,
            acquire_manifest,
        })
    });
    let manifest_app_id = GameManifest::parse(&manifest_toml)
        .id
        .filter(|s| !s.trim().is_empty());
    fs::write(&manifest_path, manifest_toml)?;

    // Copy runtime frameworks (`libmetalirconverter.dylib`, optional `libdxilconv.dylib`,
    // optional `libMoltenVK.dylib`) into `Contents/Frameworks/` so cold launch from Finder
    // works with zero developer environment variables set.
    let t_bake = Instant::now();
    let staged_vulkan = vulkan
        .map(|v| match tools {
            BuildTools::Workspace(_) => v.stage(out_app),
            BuildTools::Kit(kit) => kit.vulkan(v)?.stage(out_app),
        })
        .transpose()?;
    let staged_frameworks = if staged_vulkan.is_some() {
        StagedFrameworks {
            moltenvk: Some(contents_dir.join(dxil_metal::vulkan_bundle::DRIVER)),
            ..Default::default()
        }
    } else if let Some(profile) = precompiled {
        let mut staged = StagedFrameworks::default();
        if profile.include_moltenvk {
            let candidates = moltenvk_candidates(&FrameworkDiscoveryEnv::from_process_env());
            staged.moltenvk = Some(
                stage_first_existing(&candidates, &frameworks_dir.join("libMoltenVK.dylib"))?
                    .context("--with-moltenvk requires libMoltenVK.dylib on the build machine")?,
            );
        }
        staged
    } else {
        stage_bundle_frameworks(&frameworks_dir, workspace_root)?
    };

    // Validate captures before copying the (potentially very large) game payload.
    let baked = precompiled
        .map(|profile| {
            super::precompiled::bake(
                tools,
                &loader_bin,
                &resources_dir,
                // A source app already supplied its own captures, including
                // an intentionally absent standalone manifest. Do not merge
                // in a host recording when rebuilding with the default MSC.
                manifest_app_id
                    .as_deref()
                    .filter(|_| !rebaking && matches!(tools, BuildTools::Workspace(_))),
                pso_manifest_from,
                profile,
            )
        })
        .transpose()?;
    let bake_secs = t_bake.elapsed().as_secs_f64();

    // 4. Copy/clone all game files (EXEs, DLLs, assets) into `Contents/Resources/Game`
    let t_copy = Instant::now();
    let bundle_game_dir = resources_dir.join("Game");
    let same_dir = fs::canonicalize(&entry.install_dir)
        .ok()
        .zip(fs::canonicalize(&bundle_game_dir).ok())
        .is_some_and(|(a, b)| a == b);
    if !same_dir {
        let skip_self = fs::canonicalize(out_app).ok();
        let copy_report =
            copy_game_payload(&entry.install_dir, &bundle_game_dir, skip_self.as_deref())?;
        let skipped = copy_report.skipped_symlinks();
        if skipped > 0 {
            eprintln!(
                "note: skipped {skipped} unsafe symlink(s) while copying game payload (escaping={}, dangling={}, cycle={})",
                copy_report.symlinks_skipped_escaping,
                copy_report.symlinks_skipped_dangling,
                copy_report.symlinks_skipped_cycle,
            );
        }
        // Replace the cloned `Contents/Resources/Game/port-acquire-manifest.json` with the
        // sanitized copy (removing first so copy-on-write/read-only metadata never blocks or
        // mutates the source install directory).
        if let Some(ref sanitized) = sanitized_acquire_manifest_json {
            let game_manifest_copy = bundle_game_dir.join(ACQUIRE_MANIFEST_FILENAME);
            if game_manifest_copy.exists() || game_manifest_copy.is_symlink() {
                let _ = fs::remove_file(&game_manifest_copy);
            }
            fs::write(&game_manifest_copy, sanitized).with_context(|| {
                format!("writing sanitized {}", game_manifest_copy.display())
            })?;
        }
    }
    // 5. Post-install can write steam_appid.txt in the directory it scans.
    // A precompiled source can itself be a signed, read-only app.
    let post_steam_id = resolved_steam_app_id.unwrap_or("0");
    let post_dir = if sealed {
        &bundle_game_dir
    } else {
        &entry.install_dir
    };
    let post = apply_post_install(post_dir, post_steam_id, &resources_dir)?;
    let _ = apply_post_install(post_dir, post_steam_id, &bundle_game_dir);
    stage_timings.payload_copy_secs = t_copy.elapsed().as_secs_f64();

    // 6. Shader Pre-Compilation (parallel across cores, defaulting to all shaders unless capped
    //    via `--shader-limit`) & optional portable Tier-1 cache copy into `Contents/Resources/ShaderCache`.
    let t_shaders = Instant::now();
    let mut shaders_converted = baked.as_ref().map_or(0, |b| b.shaders);
    let mut shaders_total = shaders_converted;
    let mut shaders_failed = 0usize;
    if precompile_shaders && !sealed {
        match precompile_shaders_for_paths(
            std::slice::from_ref(&entry.install_dir),
            Some(shader_cache_dir.clone()),
            shader_limit,
        ) {
            Ok(stats) => {
                shaders_converted = stats.active_wave32_converted;
                shaders_total = stats.active_wave32_exports;
                shaders_failed = stats.active_wave32_failed;
                if stats.active_wave32_failed > 0 {
                    let msg = format!(
                        "shader precompile converted {}/{} active shader(s) ({} failed in {:.2}s)",
                        stats.active_wave32_converted,
                        stats.active_wave32_exports,
                        stats.active_wave32_failed,
                        stats.elapsed_secs
                    );
                    eprintln!("note: {msg}");
                }
            }
            Err(e) => {
                let msg = format!("shader precompile failed: {e:#}");
                eprintln!("warning: {msg}");
                warnings.push(msg);
            }
        }
    }
    if let Some(src_cache) = bundle_shader_cache_from {
        if let Ok(copied) = copy_portable_shader_cache(src_cache, &shader_cache_dir) {
            shaders_converted += copied;
        }
    }
    // 6a. Portable per-game PsoManifest bundling (`Contents/Resources/ShaderCache/pso/pso_manifest`)
    //     plus optional warm Tier-1 `.aw2s` (inside bundle) + host `MTL4Archive` prewarming
    //     (strictly outside the `.app` bundle).
    let mut pso_recipes_bundled = baked.as_ref().map_or(0, |b| b.bundle.recipes);
    let mut host_pso_prewarmed = baked.as_ref().map_or(0, |b| b.pipelines);
    let host_shader_root = WinFs::default_shader_cache_dir();
    let host_pso_root = default_pso_cache_root(None);
    let development_id = manifest_app_id.as_deref().filter(|_| !sealed);
    let resolved_pso_manifest = pso_manifest_from.map(Path::to_path_buf).or_else(|| {
        development_id.and_then(|id| discover_per_game_pso_manifest(&host_pso_root, id))
    });
    let resolved_shader_manifest =
        development_id.and_then(|id| discover_per_game_shader_manifest(&host_shader_root, id));
    if let Some(ref src_pso) = resolved_pso_manifest.filter(|_| !sealed) {
        if src_pso
            .join(dxil_metal::pso_manifest::RECORDS_FILE)
            .is_file()
        {
            match export_portable_pso_bundle(
                std::slice::from_ref(src_pso),
                resolved_shader_manifest.as_deref(),
                &shader_cache_dir,
            ) {
                Ok(exp) => {
                    pso_recipes_bundled = exp.recipes_written;
                    if exp.recipes_skipped_missing_blobs > 0 {
                        warnings.push(format!(
                            "bundled PsoManifest skipped {} recipe(s) with missing blobs",
                            exp.recipes_skipped_missing_blobs
                        ));
                    }
                }
                Err(e) => {
                    let msg = format!("failed to bundle PsoManifest {}: {e:#}", src_pso.display());
                    eprintln!("warning: {msg}");
                    warnings.push(msg);
                }
            }
        } else if pso_manifest_from.is_some() {
            let msg = format!(
                "requested --pso-manifest {} has no {}",
                src_pso.display(),
                dxil_metal::pso_manifest::RECORDS_FILE
            );
            eprintln!("warning: {msg}");
            warnings.push(msg);
        }
    }
    if !sealed && pso_recipes_bundled > 0 && precompile_shaders && prewarm_host_pso_cache {
        let mut pso_opts = PsoPrewarmOptions::new(workspace_root.to_path_buf());
        pso_opts.manifest_path = Some(manifest_path.clone());
        pso_opts.pso_manifest_dirs = vec![shader_cache_dir.join("pso/pso_manifest")];
        pso_opts.shader_manifest_dir = shader_cache_dir
            .join("manifest/records.aw2m")
            .is_file()
            .then(|| shader_cache_dir.join("manifest"));
        // Write portable Tier-1 `.aw2s` into the bundle and host-specific `MTL4Archive`
        // strictly outside the bundle into the host's local PSO cache root.
        pso_opts.shader_cache_dir = Some(shader_cache_dir.clone());
        pso_opts.pso_cache_dir = Some(host_pso_root);
        pso_opts.runner_override = Some(loader_bin.clone());
        match run_pso_prewarm(&pso_opts) {
            Ok(rep) => {
                if let Some(ref r) = rep.runner {
                    host_pso_prewarmed = r.pso_compiled;
                    shaders_converted += r.tier1_new_compiles;
                    if r.tier1_failed > 0 || r.pso_failed > 0 {
                        warnings.push(format!(
                            "host PSO prewarm compiled {}/{} Tier-1 ({} failed) and {}/{} PSO(s) ({} failed)",
                            r.tier1_compiled,
                            r.tier1_total,
                            r.tier1_failed,
                            r.pso_compiled,
                            r.pso_total,
                            r.pso_failed
                        ));
                    }
                }
            }
            Err(e) => {
                let msg = format!("host PSO prewarm skipped: {e:#}");
                eprintln!("warning: {msg}");
                warnings.push(msg);
            }
        }
        // Defensive guarantee: zero device-specific `*.mtl4a` inside the portable `.app`.
        ensure_zero_mtl4a_in_dir(&shader_cache_dir);
    }
    stage_timings.shader_precompile_secs = bake_secs + t_shaders.elapsed().as_secs_f64();

    // 6b. Use the same game files, routing and shader inventory at compile and launch.
    let t_aot = Instant::now();
    let prewarm_target_pe = bundle_game_dir.join(&exe_rel);
    let prewarm_pe = if prewarm_target_pe.is_file() {
        prewarm_target_pe.as_path()
    } else {
        primary_exe
    };
    let prewarm_game_dir = if bundle_game_dir.exists() {
        bundle_game_dir.as_path()
    } else {
        entry.install_dir.as_path()
    };
    // The staged runner activates the same read-only inventory as the launcher.
    // A workspace runner would rediscover the host's compiler and cache here.
    let mut prewarm_cmd = Command::new(if sealed { &dst_runner } else { &loader_bin });
    let aot_home;
    if vulkan.is_some() {
        prewarm_cmd
            .env_clear()
            .env("PORT_SHADER_BACKEND", "cache-only");
    }
    if sealed {
        aot_home = TempDirGuard::create_unique("port-precompiled-aot")?;
        prewarm_cmd
            .env("HOME", aot_home.path())
            .env("TMPDIR", aot_home.path())
            .env("PORT_LOG_DIR", aot_home.path().join("logs"))
            .env("TRANSLATOR_HOME", aot_home.path().join("drive"))
            .env("AW2_DRIVE_C", aot_home.path().join("drive"));
    }
    if let Some(baked) = &baked {
        prewarm_cmd
            .env("PORT_REQUIRED_SHADER_NAMESPACE", &baked.bundle.namespace)
            .env("PORT_SHADER_COMPILER", baked.bundle.policy().as_str())
            .env_remove("PORT_SHADER_SELECTION")
            .env_remove("PORT_SHADER_TARGET");
        if baked.profile != dxil_metal::native_dxil::Profile::Strict {
            prewarm_cmd.env("PORT_SHADER_PROFILE", baked.profile.as_str());
        }
    }
    prewarm_cmd
        .arg("--manifest")
        .arg(&manifest_path)
        .arg("--game-dir")
        .arg(prewarm_game_dir)
        .arg("--pe")
        .arg(prewarm_pe);
    // Feed any fingerprint-verified runtime callbacks & profiles from the host's default AOT
    // cache directory into the bundle's `Contents/Resources/AotCache` prewarm.
    if vulkan.is_none() && std::env::var_os("PORT_AOT_FALLBACK_DIR").is_none() {
        if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
            let host_aot = PathBuf::from(home).join("Library/Caches/port-factory/aot");
            if host_aot.is_dir() {
                prewarm_cmd.env("PORT_AOT_FALLBACK_DIR", &host_aot);
            }
        }
    }
    let (static_aot_modules, aot_cache_modules, aot_prewarm_error) = if let Some(host) = static_host {
        let count = link_static_runner(&mut prewarm_cmd, prewarm_pe, &host, &dst_runner)
            .context("building signed static AOT (use --no-static-aot for the disk-cache/JIT path)")?;
        fs::write(
            contents_dir.join("Info.plist"),
            crate::static_aot::mark_plist(&info_plist, count),
        )?;
        (count, 0, None)
    } else {
        prewarm_cmd.arg("--prewarm-aot").arg("--aot-dir").arg(&aot_cache_dir);
        let mut aot_prewarm_error: Option<String> = None;
        match prewarm_cmd.output() {
            Ok(out) if out.status.success() => {
                let stdout = String::from_utf8_lossy(&out.stdout);
                if !stdout.trim().is_empty() {
                    print!("{stdout}");
                }
            }
            Ok(out) => {
                let err_summary = summarize_prewarm_failure(out.status, &out.stdout, &out.stderr);
                eprintln!("WARNING: offline --prewarm-aot FAILED for {clean_title}: {err_summary}");
                eprintln!("         Contents/Resources/AotCache will be incomplete or empty; first launch will JIT on demand.");
                aot_prewarm_error = Some(err_summary.clone());
                warnings.push(format!("offline --prewarm-aot failed: {err_summary}"));
            }
            Err(e) => {
                let err_summary = format!("could not launch port-runner for --prewarm-aot: {e}");
                eprintln!("WARNING: {err_summary}");
                aot_prewarm_error = Some(err_summary.clone());
                warnings.push(err_summary);
            }
        }
        let aot_cache_modules = fs::read_dir(&aot_cache_dir)
            .ok()
            .map(|rd| {
                rd.flatten()
                    .filter(|e| {
                        let p = e.path();
                        p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("aot")
                    })
                    .count()
            })
            .unwrap_or(0);
        if aot_prewarm_error.is_none() && aot_cache_modules == 0 {
            let msg = "offline --prewarm-aot exited cleanly but wrote 0 .aot files into Contents/Resources/AotCache".to_string();
            eprintln!("WARNING: {msg}");
            warnings.push(msg);
        }
        (0, aot_cache_modules, aot_prewarm_error)
    };
    stage_timings.aot_prewarm_secs = t_aot.elapsed().as_secs_f64();

    // 7. Optional Prototype Static Rust AOT (`--max-fns N`, skipped cleanly when `max_aot_functions == 0`,
    //    since large games use `x86-runtime`'s prewarmed `.aot` block caches above).
    let ident_lower = exec_ident.to_ascii_lowercase();
    let mut aot_functions_compiled = 0usize;
    let mut aot_instructions_lowered = 0usize;
    let mut extra_aot_dylibs: Vec<String> = Vec::new();
    let (image_base, size_of_image, aot_dylib_name, aot_dylib_path) = if let Some((base, size)) = image_layout {
        (base, size, String::new(), None)
    } else {
        let mut aot_opts = AotOptions::default();
        aot_opts.emit_win64_abi_attr = false;
        aot_opts.max_functions = max_aot_functions;

        let aot_out = compile_pe_file_to_rust(primary_exe, db, &aot_opts)?;
        aot_functions_compiled = aot_out.functions.len();
        aot_instructions_lowered = aot_out.lowered_instructions;

        let aot_rs_path = aot_dir.join(format!("{ident_lower}_aot.rs"));
        fs::write(&aot_rs_path, &aot_out.rust_source)?;

        // Write symbol table `.syms` for crash / profiler symbolication
        let exe_file_name = primary_exe
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("game.exe");
        let mut syms_txt = format!(
            "# aw2-syms v1 image={} base=0x{:x} count={}\n",
            exe_file_name,
            aot_out.image_base,
            aot_out.functions.len()
        );
        for f in &aot_out.functions {
            use std::fmt::Write as _;
            let _ = writeln!(
                syms_txt,
                "{:08x}\t{:08x}\taot\tVerified\t{}",
                f.begin_rva,
                f.end_rva.saturating_sub(f.begin_rva),
                f.rust_ident
            );
        }
        fs::write(symbols_dir.join(format!("{exe_file_name}.syms")), syms_txt)?;

        // Also AOT-compile companion `*_loader.dll` in the game directory if present
        for pe_file in collect_pe_files(&entry.install_dir).unwrap_or_default() {
            if &pe_file == primary_exe {
                continue;
            }
            let pe_file = &pe_file;
            let fname = pe_file
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            if fname.to_ascii_lowercase().contains("loader")
                && fname.to_ascii_lowercase().ends_with(".dll")
            {
                if let Ok(dll_aot) = compile_pe_file_to_rust(pe_file, db, &aot_opts) {
                    aot_functions_compiled += dll_aot.functions.len();
                    aot_instructions_lowered += dll_aot.lowered_instructions;
                    let stem = pe_file
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("companion")
                        .to_ascii_lowercase();
                    let dll_rs = aot_dir.join(format!("{stem}_aot.rs"));
                    let _ = fs::write(&dll_rs, &dll_aot.rust_source);
                    let dll_dylib = frameworks_dir.join(format!("lib{stem}_aot.dylib"));
                    let st = Command::new("rustc")
                        .args([
                            "--edition=2021",
                            "--crate-type",
                            "cdylib",
                            "-C",
                            "opt-level=2",
                            &dll_rs.to_string_lossy(),
                            "-o",
                            &dll_dylib.to_string_lossy(),
                        ])
                        .status();
                    if st.is_ok_and(|s| s.success()) {
                        extra_aot_dylibs.push(format!("lib{stem}_aot.dylib"));
                    }
                }
            }
        }

        // Compile primary AOT dynamic library (`Contents/Frameworks/lib<ident_lower>_aot.dylib`)
        let dylib_name = format!("lib{ident_lower}_aot.dylib");
        let dylib_path = frameworks_dir.join(&dylib_name);
        let dylib_status = Command::new("rustc")
            .args([
                "--edition=2021",
                "--crate-type",
                "cdylib",
                "-C",
                "opt-level=2",
                &aot_rs_path.to_string_lossy(),
                "-o",
                &dylib_path.to_string_lossy(),
            ])
            .status()
            .context("compiling native ARM64 AOT dylib with rustc")?;
        if !dylib_status.success() {
            bail!(
                "rustc failed to compile AOT dylib {}",
                dylib_path.display()
            );
        }
        (
            aot_out.image_base,
            aot_out.size_of_image,
            dylib_name,
            Some(dylib_path),
        )
    };

    // 8. Sign nested Mach-O binaries in Frameworks (no entitlements) and MacOS (`dxil-metald`
    //    with zero entitlements; `port-runner` with minimal `com.apple.security.cs.allow-jit`),
    //    then sign the `.app` bundle ONCE (do NOT sign `standalone_bin_path` separately first,
    //    because signing `CFBundleExecutable` resolves to the enclosing `.app` bundle and hashes
    //    the entire `Contents/Resources/Game` payload a full extra time!).
    //    When signing with an explicit certificate identity (`--sign-identity` /
    //    `PORT_CODESIGN_IDENTITY`), Hardened Runtime (`--options runtime`, plus `--timestamp` for
    //    Developer ID) is enabled on executables; ad-hoc (`-`) omits Hardened Runtime so Library
    //    Validation does not reject `dlopen` of bundled dylibs lacking a Team ID.
    let t_sign = Instant::now();
    let ent_tmp = TempDirGuard::create_unique("port-factory-entitlements")?;
    let runtime_ent_path = ent_tmp.path().join("runtime.entitlements");
    fs::write(&runtime_ent_path, generate_macos_runtime_entitlements_plist()).with_context(
        || format!("writing runtime entitlements {}", runtime_ent_path.display()),
    )?;
    if let Ok(rd) = fs::read_dir(&frameworks_dir) {
        for f in rd.flatten() {
            let p = f.path();
            if p.is_file() {
                codesign_macos_target(&p, &sign_opts, None, false)?;
            }
        }
    }
    let shaderd_bin_dst = macos_dir.join("dxil-metald");
    if shaderd_bin_dst.is_file() {
        set_executable_mode(&shaderd_bin_dst)?;
        codesign_macos_target(&shaderd_bin_dst, &sign_opts, None, true)?;
    }
    let runner_bin_dst = macos_dir.join("port-runner");
    if runner_bin_dst.is_file() {
        set_executable_mode(&runner_bin_dst)?;
        codesign_macos_target(&runner_bin_dst, &sign_opts, Some(&runtime_ent_path), true)?;
    }
    let nested_sign_secs = t_sign.elapsed().as_secs_f64();
    let package = staged_vulkan
        .map(|stage| stage.install(&contents_dir, Path::new(&exe_rel)))
        .transpose()?;

    // 9. Build lightweight native ARM64 launcher executable (`Contents/MacOS/<exec_ident>`).
    let standalone_bin_path = macos_dir.join(exec_ident);
    let standalone_rs_path = aot_dir.join(format!("{ident_lower}_standalone_main.rs"));
    let launcher_cfg = BundleLauncherConfig {
        clean_title,
        store: store_label.as_deref(),
        app_id: &entry.app_id,
        steam_app_id: resolved_steam_app_id,
        exe_rel: &exe_rel,
        image_base,
        size_of_image,
        aot_fn_count: aot_functions_compiled,
        aot_dylib_name: &aot_dylib_name,
        extra_aot_dylibs: &extra_aot_dylibs,
    };
    let standalone_src = launcher_source(
        &launcher_cfg,
        baked.as_ref().map_or("", |b| b.bundle.namespace.as_str()),
        baked
            .as_ref()
            .filter(|b| b.profile != dxil_metal::native_dxil::Profile::Strict)
            .map_or("", |b| b.profile.as_str()),
        package.as_ref().map_or("", |p| p.id.as_str()),
        static_aot_modules,
    );
    fs::write(&standalone_rs_path, &standalone_src)?;

    let bin_status = Command::new("rustc")
        .args([
            "--edition=2021",
            "-C",
            "opt-level=2",
            &standalone_rs_path.to_string_lossy(),
            "-o",
            &standalone_bin_path.to_string_lossy(),
        ])
        .status()
        .context("compiling standalone native ARM64 Mach-O executable with rustc")?;
    if !bin_status.success() {
        bail!(
            "rustc failed to compile standalone Mach-O executable {}",
            standalone_bin_path.display()
        );
    }

    set_executable_mode(&standalone_bin_path)?;
    let t_sign = Instant::now();
    codesign_macos_target(out_app, &sign_opts, Some(&runtime_ent_path), true)?;
    drop(ent_tmp);

    // Record an external `CDHash`-bound verification receipt immediately after signing (strictly
    // outside the `.app` bundle so the signature remains untouched) so `bundle-verify` on the
    // unchanged payload avoids redundantly re-hashing 100+ GiB of read-only game assets.
    #[cfg(target_os = "macos")]
    if let Err(e) = record_bundle_signing_receipt(out_app) {
        let msg = format!("could not record external signing verification receipt: {e:#}");
        eprintln!("warning: {msg}");
        warnings.push(msg);
    }
    stage_timings.codesign_secs = nested_sign_secs + t_sign.elapsed().as_secs_f64();
    stage_timings.total_secs = t_total.elapsed().as_secs_f64();

    Ok(SteamConvertResult {
        app_id: entry.app_id.clone(),
        store: store_label,
        game_name: entry.name.clone(),
        source_dir: entry.install_dir.clone(),
        primary_exe: primary_exe.to_path_buf(),
        output_path: out_app.to_path_buf(),
        format: ConversionFormat::MacOsApp,
        win32_readiness_pct: entry.readiness_pct(),
        v8_jitless,
        shaders_converted,
        shaders_total,
        shaders_failed,
        pso_recipes_bundled,
        host_pso_prewarmed,
        registry_keys_seeded: post.registry_entries.len(),
        aot_cache_modules,
        static_aot_modules,
        aot_prewarm_error,
        aot_functions_compiled,
        aot_instructions_lowered,
        aot_dylib_path,
        standalone_executable: Some(standalone_bin_path),
        staged_frameworks,
        vulkan_package: package.as_ref().map(|p| p.description()),
        signing_summary: sign_opts.describe(),
        warnings,
        stage_timings,
    })
}
