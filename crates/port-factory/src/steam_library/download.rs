//! Steam Windows x64 depot downloader (`steam-setup`, `steam-download`, `steam-port`),
//! packaged `.app` inventory, external SSD discovery, and verified bundle export.

use super::discovery::{
    default_apps_dir, default_steam_downloads_dir, dir_size_bytes_shallow_fast,
    resolve_steam_target_app_id,
    sanitize_game_title, scan_all_steam_libraries,
};
use super::macos_bundle::{convert_game, ConversionFormat, SteamConvertOptions};
use super::verify::{format_bundle_verify_report, verify_app_bundle, BundleVerifyReport};
use crate::bundle_common::{
    is_appledouble_sidecar, volume_supports_native_xattrs,
};
#[cfg(target_os = "macos")]
use crate::bundle_codesign::verify_bundle_codesign_fast;
use anyhow::{bail, Context, Result};
use port_manifest::GameManifest;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Locate an installed `DepotDownloader` binary across env override, sibling `.app` directory,
/// `~/.local/opt/depotdownloader`, `~/.local/bin`, `$PATH`, and standard prefixes.
pub fn find_depot_downloader() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("PORT_DEPOT_DOWNLOADER")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
    {
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for name in ["DepotDownloader", "depotdownloader"] {
                let cand = dir.join(name);
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        for rel in [
            ".local/opt/depotdownloader/DepotDownloader",
            ".local/bin/DepotDownloader",
            ".local/bin/depotdownloader",
        ] {
            let cand = home.join(rel);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    which_binary("DepotDownloader").or_else(|| which_binary("depotdownloader"))
}

/// Parse the official `SteamRE/DepotDownloader` GitHub release JSON to extract
/// `(tag_name, download_url)` for the native macOS archive matching `arch` (`"arm64"` or `"x64"`).
pub fn parse_depot_downloader_release_asset(
    release_json: &str,
    arch: &str,
) -> Option<(String, String)> {
    let release: serde_json::Value = serde_json::from_str(release_json).ok()?;
    let tag = release["tag_name"].as_str()?;
    let target = format!("DepotDownloader-macos-{arch}.zip");
    let asset = release["assets"].as_array()?.iter().find(|a| a["name"] == target)?;
    Some((tag.into(), asset["browser_download_url"].as_str()?.into()))
}

/// Download and install the standalone native macOS `SteamRE/DepotDownloader` release
/// (zero `.NET` runtime dependency; native Apple Silicon `arm64` binary) into
/// `~/.local/opt/depotdownloader/DepotDownloader` (or `install_dir`) and symlink `~/.local/bin/DepotDownloader`.
pub fn install_depot_downloader(install_dir: Option<&Path>) -> Result<PathBuf> {
    let data = crate::store::tools::install(&crate::store::Request {
        id: "depot-downloader".into(),
        out: install_dir.map(Path::to_owned),
        ..Default::default()
    })?;
    Ok(PathBuf::from(data["path"].as_str().context("missing installed path")?))
}

#[derive(Debug, Clone)]
pub struct SteamDownloadOptions {
    pub app_id: u32,
    pub output_dir: PathBuf,
    pub username: Option<String>,
    pub branch: String,
    pub use_qr: bool,
    pub validate: bool,
    pub dry_run: bool,
}

pub(crate) fn parse_qr_cached_username(stdout: &str) -> Option<String> {
    const MARKER: &str = "login with -username ";
    let idx = stdout.find(MARKER)?;
    let rest = &stdout[idx + MARKER.len()..];
    let user = rest.split_whitespace().next()?.trim();
    (!user.is_empty()).then(|| user.to_string())
}

/// Download or verify/repair a Windows 64-bit (`-os windows -osarch 64`) Steam game by AppID
/// and run post-install preparation (`steam_appid.txt`, `steam_registry.tsv`, metadata stamp).
pub fn download_steam_game(
    workspace_root: &Path,
    opts: &SteamDownloadOptions,
) -> Result<PathBuf> {
    download_depot(workspace_root, opts, true)
}

fn download_depot(
    _workspace_root: &Path,
    opts: &SteamDownloadOptions,
    prepare: bool,
) -> Result<PathBuf> {
    crate::store::legacy(opts, prepare)
}

/// Options for the one-command end-to-end Steam -> SSD-portable `.app` workflow (`steam-port`).
#[derive(Debug, Clone)]
pub struct SteamPortOptions {
    pub allow_steam_ipc: bool,
    pub bundle_msc: bool,
    pub manifest: Option<PathBuf>,
    pub target: String,
    pub download_dir: Option<PathBuf>,
    pub output_app: Option<PathBuf>,
    pub username: Option<String>,
    pub branch: String,
    pub use_qr: bool,
    pub validate: bool,
    pub skip_download: bool,
    pub precompile_shaders: bool,
    pub emit_static_aot: bool,
    pub shader_limit: Option<usize>,
    pub copy_to: Option<PathBuf>,
    pub dry_run: bool,
}

/// Summary of an end-to-end `steam-port` run.
#[derive(Debug, Clone)]
pub struct SteamPortResult {
    pub app_id: u32,
    pub title: String,
    pub game_dir: PathBuf,
    pub app_bundle: PathBuf,
    pub verify_report: Option<BundleVerifyReport>,
    pub exported_path: Option<PathBuf>,
}

/// End-to-end Steam game port workflow:
/// 1. Download / update / repair Windows x64 depot via `DepotDownloader` (unless `skip_download`).
/// 2. Convert into a self-contained SSD-portable `.app` (`--copy-game --max-fns 0`).
/// 3. Verify portability with [`verify_app_bundle`].
/// 4. Optionally copy the verified `.app` to an external SSD volume (`copy_to`).
pub fn port_steam_game(workspace_root: &Path, opts: &SteamPortOptions) -> Result<SteamPortResult> {
    let report = scan_all_steam_libraries(workspace_root)?;
    let (app_id, title, existing_win_dir) = resolve_steam_target_app_id(&report, &opts.target)?;
    let clean_title = sanitize_game_title(&title);

    let game_dir = opts
        .download_dir
        .clone()
        .or(existing_win_dir.clone())
        .unwrap_or_else(|| default_steam_downloads_dir().join(&clean_title));
    let app_bundle = opts
        .output_app
        .clone()
        .unwrap_or_else(|| default_apps_dir(workspace_root).join(format!("{clean_title}.app")));

    if opts.dry_run {
        println!("=== Port Factory One-Command Steam Port Plan ===");
        println!("  Game          : {title} (AppID {app_id})");
        println!("  Game Dir      : {}", game_dir.display());
        println!("  Output Bundle : {}", app_bundle.display());
        if !opts.skip_download {
            let dl_opts = SteamDownloadOptions {
                app_id,
                output_dir: game_dir.clone(),
                username: opts.username.clone(),
                branch: opts.branch.clone(),
                use_qr: opts.use_qr,
                validate: opts.validate || existing_win_dir.is_some(),
                dry_run: true,
            };
            let _ = download_steam_game(workspace_root, &dl_opts)?;
        } else {
            println!(
                "  Step 1        : skip download (use existing {})",
                game_dir.display()
            );
        }
        let manifest = opts.manifest.as_ref().map_or(String::new(), |p| format!(" --manifest {p:?}"));
        let aot = if opts.emit_static_aot { "" } else { " --no-static-aot" };
        println!("  Step 2        : steam-convert {game_dir:?} --format app{manifest}{aot} --out {app_bundle:?}");
        println!("  Step 3        : bundle-verify \"{}\"", app_bundle.display());
        if let Some(ref dest) = opts.copy_to {
            println!(
                "  Step 4        : bundle-export \"{}\" \"{}\"",
                app_bundle.display(),
                dest.display()
            );
        }
        return Ok(SteamPortResult {
            app_id,
            title,
            game_dir,
            app_bundle,
            verify_report: None,
            exported_path: None,
        });
    }

    if !opts.skip_download {
        let dl_opts = SteamDownloadOptions {
            app_id,
            output_dir: game_dir.clone(),
            username: opts.username.clone(),
            branch: opts.branch.clone(),
            use_qr: opts.use_qr,
            validate: opts.validate || existing_win_dir.is_some(),
            dry_run: false,
        };
        download_depot(workspace_root, &dl_opts, false)?;
    }

    let convert_target = if existing_win_dir
        .as_ref()
        .is_some_and(|d| d == &game_dir)
    {
        app_id.to_string()
    } else {
        game_dir.to_string_lossy().into_owned()
    };

    let convert_opts = SteamConvertOptions {
        allow_steam_ipc: opts.allow_steam_ipc,
        bundle_msc: opts.bundle_msc,
        vulkan: None,
        precompiled: None,
        target: convert_target,
        format: ConversionFormat::MacOsApp,
        output_path: Some(app_bundle.clone()),
        precompile_shaders: opts.precompile_shaders,
        shader_limit: opts.shader_limit,
        emit_static_aot: opts.emit_static_aot,
        max_aot_functions: 0,
        bundle_shader_cache_from: None,
        pso_manifest_from: None,
        prewarm_host_pso_cache: opts.precompile_shaders,
        codesign_identity: None,
    };
    convert_game(
        &super::shader_kit::BuildTools::Workspace(workspace_root),
        opts.manifest.as_deref(),
        &convert_opts,
        Some(app_id),
    )?;

    let verify = verify_app_bundle(&app_bundle)?;
    print!("{}", format_bundle_verify_report(&verify));
    if !verify.passed() {
        bail!(
            "packaged bundle {} failed portability verification ({} failure(s))",
            app_bundle.display(),
            verify.fail_count()
        );
    }

    let exported_path = if let Some(ref dest) = opts.copy_to {
        Some(export_app_bundle(&app_bundle, dest, false)?)
    } else {
        None
    };

    Ok(SteamPortResult {
        app_id,
        title,
        game_dir,
        app_bundle,
        verify_report: Some(verify),
        exported_path,
    })
}

/// Summary of a packaged macOS `.app` bundle managed by Port Factory.
#[derive(Debug, Clone)]
pub struct PackagedBundleInfo {
    pub platform: String,
    pub signing: String,
    pub bundle_id: String,
    pub name: String,
    pub path: PathBuf,
    pub runtime: String,
    pub game_exe: String,
    pub aot_modules: usize,
    pub has_metal_irconverter: bool,
    pub has_dxilconv: bool,
    pub has_moltenvk: bool,
    pub is_symlinked_game: bool,
    pub size_bytes: u64,
}

// Listing an IPA must not inflate its game payload. Signature presence is
// advisory here. Only ios-verify verifies the complete signed resource seal.
fn bundle_metadata(app: &Path) -> (String, String, String, usize) {
    let ipa = app.is_file();
    let mac = app.join("Contents").is_dir();
    let info = if ipa {
        Command::new("/usr/bin/unzip").arg("-p").arg(app).arg("Payload/*.app/Info.plist")
            .output().ok().and_then(|out| crate::plist_xml::Value::from_bytes(&out.stdout).ok())
    } else {
        crate::plist_xml::Value::from_file(app.join(if mac { "Contents/Info.plist" } else { "Info.plist" })).ok()
    };
    let key = |name: &str| info.as_ref()?.as_dictionary()?.get(name)?.as_string();
    let platform = if mac { "macOS" } else if key("DTPlatformName") == Some("iphonesimulator") {
        "iOS Simulator"
    } else { "iOS" };
    let signing = if ipa {
        if Command::new("/usr/bin/unzip").arg("-Z1").arg(app)
            .arg("Payload/*.app/_CodeSignature/CodeResources").output().is_ok_and(|o| o.status.success()) {
            "signature present (unchecked)"
        } else { "signature missing" }
    } else if crate::ios_bundle::is_adhoc(app) {
        "ad-hoc"
    } else if Command::new("codesign").arg("-dv").arg(app).output().is_ok_and(|o|o.status.success()) {
        "signed (unchecked)"
    } else { "unsigned" };
    (platform.into(), signing.into(), key("CFBundleIdentifier").unwrap_or_default().into(),
        key(crate::static_aot::PLIST_KEY).and_then(|s|s.parse().ok()).unwrap_or(0))
}

/// Enumerate packaged `.app` bundles in `<workspace>/out/apps/` and `~/Games/PortFactory/Apps/`.
pub fn list_packaged_bundles(workspace_root: &Path) -> Vec<PackagedBundleInfo> {
    list_packaged_bundles_in(workspace_root, Vec::new())
}

pub fn list_packaged_bundles_in(workspace_root: &Path, mut dirs: Vec<PathBuf>) -> Vec<PackagedBundleInfo> {
    dirs.extend([default_apps_dir(workspace_root), workspace_root.join("out/ios")]);
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        let user_apps = home.join("Games/PortFactory/Apps");
        if user_apps.is_dir() && !dirs.contains(&user_apps) {
            dirs.push(user_apps);
        }
    }

    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for root in dirs {
        let Ok(rd) = fs::read_dir(&root) else {
            continue;
        };
        let mut entries: Vec<PathBuf> = rd
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.is_file() && p.extension().is_some_and(|e|e=="ipa") || p.is_dir()
                    && p.extension()
                        .and_then(|s| s.to_str())
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
            })
            .collect();
        entries.sort();

        for app in entries {
            let canon = fs::canonicalize(&app).unwrap_or_else(|_| app.clone());
            if !seen.insert(canon) {
                continue;
            }
            let contents = app.join("Contents");
            let macos = contents.join("MacOS");
            let fw = contents.join("Frameworks");
            let res = contents.join("Resources");

            let (platform, signing, bundle_id, static_modules) = bundle_metadata(&app);
            let runtime = if platform != "macOS" {
                "PortHost".to_string()
            } else if macos.join("port-runner").is_file() {
                "port-runner".to_string()
            } else if macos.join("aw2-loader").is_file() {
                "aw2-loader".to_string()
            } else if macos.join("port-factory").is_file() || macos.join("ASPF").is_file() {
                // Skip the Port Factory launcher bundle itself when listing ported game apps.
                continue;
            } else {
                "unknown".to_string()
            };

            let res = if platform == "macOS" { res } else { app.clone() };
            let game_exe = fs::read_to_string(res.join("game.toml"))
                .ok()
                .and_then(|s| GameManifest::parse(&s).exe)
                .unwrap_or_default();

            let aot_dir = res.join("AotCache");
            let aot_native_xattrs = volume_supports_native_xattrs(&aot_dir);
            let aot_modules = fs::read_dir(&aot_dir)
                .ok()
                .map(|r| {
                    r.flatten()
                        .filter(|e| {
                            let p = e.path();
                            p.is_file()
                                && !is_appledouble_sidecar(&p, aot_native_xattrs)
                                && p.extension().and_then(|s| s.to_str()) == Some("aot")
                        })
                        .count()
                })
                .unwrap_or(0);

            let is_symlinked_game = fs::symlink_metadata(res.join("Game"))
                .map(|m| m.file_type().is_symlink())
                .unwrap_or(false);

            let name = app
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("App")
                .to_string();

            out.push(PackagedBundleInfo {
                name,
                size_bytes: if app.is_file() { app.metadata().map_or(0, |m|m.len()) } else { dir_size_bytes_shallow_fast(&app) },
                aot_modules: if platform == "macOS" { aot_modules } else { static_modules },
                platform,
                signing,
                bundle_id,
                path: app,
                runtime,
                game_exe,
                has_metal_irconverter: fw.join("libmetalirconverter.dylib").is_file(),
                has_dxilconv: fw.join("libdxilconv.dylib").is_file(),
                has_moltenvk: fw.join("libMoltenVK.dylib").is_file(),
                is_symlinked_game,
            });
        }
    }
    out
}

/// Mounted external volume under `/Volumes/` suitable as an SSD copy destination.
#[derive(Debug, Clone)]
pub struct ExternalVolumeInfo {
    pub name: String,
    pub path: PathBuf,
    pub free_bytes: u64,
    pub total_bytes: u64,
}

/// List non-system mounted volumes under `/Volumes/` (external SSDs, USB drives, disk images).
pub fn list_external_volumes() -> Vec<ExternalVolumeInfo> {
    let mut out = Vec::new();
    let volumes_root = Path::new("/Volumes");
    let Ok(rd) = fs::read_dir(volumes_root) else {
        return out;
    };
    let mut entries: Vec<PathBuf> = rd
        .flatten()
        .filter_map(|e| {
            let ft = e.file_type().ok()?;
            if ft.is_symlink() || !ft.is_dir() {
                return None;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.')
                || matches!(
                    name.as_str(),
                    "Recovery" | "Preboot" | "VM" | "Update" | "Macintosh HD"
                )
            {
                return None;
            }
            Some(e.path())
        })
        .collect();
    entries.sort();

    for vol in entries {
        let name = vol
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("Volume")
            .to_string();
        let (total_bytes, free_bytes) = df_volume_bytes(&vol).unwrap_or((0, 0));
        out.push(ExternalVolumeInfo {
            name,
            path: vol,
            free_bytes,
            total_bytes,
        });
    }
    out
}

fn df_volume_bytes(path: &Path) -> Option<(u64, u64)> {
    let out = Command::new("/bin/df")
        .args(["-k", &path.to_string_lossy()])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().nth(1)?;
    let cols: Vec<&str> = line.split_whitespace().collect();
    if cols.len() < 4 {
        return None;
    }
    let total_kb = cols[1].parse::<u64>().ok()?;
    let avail_kb = cols[3].parse::<u64>().ok()?;
    Some((total_kb.saturating_mul(1024), avail_kb.saturating_mul(1024)))
}

/// Verify and copy a self-contained `.app` bundle to an external SSD or target folder.
/// Refuses to export a non-portable bundle unless `force == true`.
pub fn export_app_bundle(app_path: &Path, dest: &Path, force: bool) -> Result<PathBuf> {
    if app_path.extension().is_some_and(|e| e == "ipa")
        || (app_path.join("Info.plist").is_file() && !app_path.join("Contents").exists())
    {
        let report = crate::ios_bundle::verify_ios_bundle(app_path)?;
        anyhow::ensure!(report.ok(), "iOS verification failed: {:?}", report.issues);
        anyhow::ensure!(dest.is_dir(), "choose a destination directory");
        let name = app_path.file_name().context("missing bundle name")?;
        let output = dest.join(name);
        anyhow::ensure!(!output.try_exists()?, "destination already exists");
        dxil_metal::precompiled::ensure_outside_bundle(app_path, &output)?;
        let stage = crate::bundle_common::TempDirGuard::beside(&output)?;
        let copy = stage.path().join(name);
        let status = Command::new("/bin/cp").arg("-R").arg(app_path).arg(&copy).status()?;
        anyhow::ensure!(status.success() && crate::ios_bundle::verify_ios_bundle(&copy)?.ok(),
            "iOS export failed verification");
        fs::rename(copy, &output)?;
        return Ok(output);
    }
    if !app_path.is_dir() {
        bail!("source bundle does not exist: {}", app_path.display());
    }
    let report = verify_app_bundle(app_path)?;
    if !report.passed() && !force {
        bail!(
            "refusing to export non-portable bundle {} (pass --force to override):\n{}",
            app_path.display(),
            format_bundle_verify_report(&report)
        );
    }

    let app_name = app_path
        .file_name()
        .context("source bundle has no file name")?;
    let dest_app = if dest
        .extension()
        .and_then(|s| s.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
    {
        dest.to_path_buf()
    } else {
        fs::create_dir_all(dest)
            .with_context(|| format!("creating export destination {}", dest.display()))?;
        dest.join(app_name)
    };

    if let Some(parent) = dest_app.parent() {
        fs::create_dir_all(parent)?;
    }

    dxil_metal::precompiled::ensure_outside_bundle(app_path, &dest_app)?;
    let output = dest_app;
    let stage = crate::bundle_common::TempDirGuard::beside(&output)?;
    let dest_app = stage
        .path()
        .join(output.file_name().context("missing export name")?);
    println!(
        "Exporting {} -> {} ...",
        app_path.display(),
        dest_app.display()
    );
    let rsync_status = Command::new("/usr/bin/rsync")
        .env("COPYFILE_DISABLE", "1")
        .args([
            "-aW",
            "--delete",
            &format!("{}/", app_path.display()),
            &format!("{}/", dest_app.display()),
        ])
        .status();

    let copied = match rsync_status {
        Ok(st) if st.success() => true,
        _ => {
            let _ = fs::remove_dir_all(&dest_app);
            Command::new("/bin/cp")
                .env("COPYFILE_DISABLE", "1")
                .args([
                    "-R",
                    &app_path.to_string_lossy(),
                    &dest_app.to_string_lossy(),
                ])
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        }
    };
    if !copied {
        bail!(
            "failed to copy {} to {}",
            app_path.display(),
            dest_app.display()
        );
    }

    #[cfg(target_os = "macos")]
    {
        let result = verify_bundle_codesign_fast(&dest_app, true)?;
        anyhow::ensure!(
            result.passed,
            "exported signature verification failed: {}",
            result.detail
        );
    }
    crate::bundle_common::publish_app(&dest_app, &output)?;
    println!("Exported bundle to {}", output.display());
    Ok(output)
}

fn which_binary(name: &str) -> Option<PathBuf> {
    if let Some(path_env) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_env) {
            let p = dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    for prefix in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"] {
        let p = Path::new(prefix).join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    None
}
