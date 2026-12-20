//! Platform observations and static diagnostics. Import counts never establish playability.
use crate::{
    audit_game::{self, GameAuditReport},
    ios_bundle::capture,
    scanner, steam_library,
    win32_db::Win32Database,
};
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::LazyLock,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum CompatibilityTier {
    Verified,
    Playable,
    Boots,
    Experimental,
    Blocked,
    #[default]
    Untested,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompatibilityBlocker {
    Pe32,
    Anticheat,
    Drm,
    MissingApis,
    UnsupportedGpuApi,
    NoIosShaderCapture,
    UnsupportedIosShaderRecipe,
    MissingMoltenvk,
    UnimplementedInstructions,
    RequiresLiveStoreAuth,
    NoExecutable,
}
use CompatibilityBlocker::*;
use CompatibilityTier::*;

#[derive(Debug, Clone, Serialize)]
pub struct ImportCoverage {
    pub resolved: usize,
    pub total: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct CompatibilityEvidence {
    pub game_version: Option<String>,
    pub build_id: Option<String>,
    pub aspf_version: String,
    pub hardware: String,
    pub source: String,
    pub unimplemented_instruction_count: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct PlatformCompatibility {
    pub tier: CompatibilityTier,
    pub reasons: Vec<String>,
    pub blockers: Vec<CompatibilityBlocker>,
    pub graphics_apis: Vec<String>,
    pub import_coverage: Option<ImportCoverage>,
    pub evidence: Option<CompatibilityEvidence>,
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct Platforms {
    pub macos: PlatformCompatibility,
    pub ios: PlatformCompatibility,
}

#[derive(Debug, Serialize)]
pub struct CompatibilityReport {
    pub schema_version: u32,
    pub store: String,
    pub app_id: String,
    pub title: String,
    pub installed: bool,
    #[serde(flatten)]
    pub compatibility: Platforms,
}

struct Record {
    store: String,
    id: String,
    title: String,
    platform: String,
    rating: PlatformCompatibility,
}

pub const PE32_REASON: &str =
    "32-bit Windows (PE32) executable is not supported; 64-bit x86-64 (PE32+) is required";
const EMBEDDED: &str = include_str!("../../../db/compatibility.tsv");
static CATALOG: LazyLock<Vec<Record>> =
    LazyLock::new(|| parse_catalog(EMBEDDED).expect("validated compatibility catalog"));

fn parse_catalog(raw: &str) -> Result<Vec<Record>> {
    let mut lines = raw.lines();
    ensure!(
        lines.next() == Some("store\tapp_id\ttitle\tplatform\ttier\tgame_version\tbuild_id\taspf_version\thardware\tsource\tunimplemented_instruction_count\tgraphics_apis\treason\tblockers"),
        "invalid compatibility header"
    );
    let mut records = Vec::new();
    let optional = |s: &str| (!s.is_empty()).then(|| s.to_owned());
    for line in lines {
        let fields: Vec<_> = line.split('\t').map(str::trim).collect();
        let &[store, id, title, platform, tier, version, build, aspf, hardware, source, count, apis, reason, blockers] =
            fields.as_slice()
        else {
            anyhow::bail!("invalid compatibility record")
        };
        ensure!(
            matches!(platform, "macos" | "ios")
                && matches!(store, "steam" | "epic")
                && [id, title, aspf, hardware, source, apis, reason]
                    .iter()
                    .all(|s| !s.is_empty())
                && (!version.is_empty() || !build.is_empty()),
            "incomplete compatibility evidence for {id}"
        );
        let tier: CompatibilityTier = serde_json::from_value(Value::String(tier.into()))?;
        let blockers = blockers
            .split(',')
            .filter(|s| *s != "-")
            .map(|s| serde_json::from_value(Value::String(s.into())))
            .collect::<Result<Vec<CompatibilityBlocker>, _>>()?;
        let count = optional(count).map(|s| s.parse::<u64>()).transpose()?;
        ensure!(
            matches!(tier, Boots | Playable | Verified | Blocked)
                && (tier != Verified || (count == Some(0) && blockers.is_empty())),
            "invalid evidence tier or missing zero-hit verification for {id}"
        );
        ensure!(
            !records
                .iter()
                .any(|r: &Record| r.store == store && r.id == id && r.platform == platform),
            "duplicate compatibility record for {id}"
        );
        let mut rating = PlatformCompatibility {
            tier,
            blockers,
            reasons: vec![
                reason.into(),
                format!(
                    "Historical test for {} (project snapshot {aspf}).",
                    if version.is_empty() { build } else { version }
                ),
            ],
            graphics_apis: apis.split(',').map(String::from).collect(),
            evidence: Some(CompatibilityEvidence {
                game_version: optional(version),
                build_id: optional(build),
                aspf_version: aspf.into(),
                hardware: hardware.into(),
                source: source.into(),
                unimplemented_instruction_count: count,
            }),
            ..Default::default()
        };
        if let Some(n) = count {
            rating.hits(n);
        }
        records.push(Record {
            store: store.into(),
            id: id.into(),
            title: title.into(),
            platform: platform.into(),
            rating,
        });
    }
    Ok(records)
}

pub(crate) fn validate_catalog(raw: &str) -> Result<()> {
    parse_catalog(raw)?;
    Ok(())
}

impl PlatformCompatibility {
    fn issue(&mut self, kind: CompatibilityBlocker, reason: impl Into<String>, hard: bool) {
        if !self.blockers.contains(&kind) {
            self.blockers.push(kind);
        }
        self.reasons.insert(0, reason.into());
        if hard {
            self.tier = Blocked;
        } else if self.tier == Verified {
            self.tier = Experimental;
        }
    }

    fn hits(&mut self, n: u64) {
        if n > 0 {
            self.issue(
                UnimplementedInstructions,
                format!("The runtime skipped {n} unimplemented x86 instruction(s). Review the boot report."),
                false,
            );
            if !matches!(self.tier, Blocked | Untested) {
                self.tier = Experimental;
            }
        }
    }
}

impl Platforms {
    fn catalog(
        records: &[Record],
        store: &str,
        id: &str,
        title: &str,
        installed: bool,
        version: &str,
    ) -> Self {
        let mut out = Self::default();
        for (name, rating) in [("macos", &mut out.macos), ("ios", &mut out.ios)] {
            if let Some(r) = records.iter().find(|r| {
                r.platform == name
                    && r.store == store
                    && (r.id == id || (store == "epic" && r.title.eq_ignore_ascii_case(title)))
            }) {
                *rating = r.rating.clone();
                let e = rating.evidence.as_ref().unwrap();
                let tested = if store == "steam" {
                    &e.build_id
                } else {
                    &e.game_version
                };
                if installed
                    && ((!version.is_empty() && tested.as_deref().is_some_and(|v| v != version))
                        || (rating.tier == Verified && (version.is_empty() || tested.is_none())))
                {
                    rating.tier = Untested;
                    rating.reasons.insert(
                        0,
                        "Installed version could not be matched to the tested release.".into(),
                    );
                }
            } else {
                rating.graphics_apis.push("unknown".into());
                rating.reasons.push(
                    if installed {
                        "Installed. Run compatibility for static inspection."
                    } else {
                        "Not installed; static inspection pending"
                    }
                    .into(),
                );
            }
        }
        out
    }

    fn each(&mut self) -> [&mut PlatformCompatibility; 2] {
        [&mut self.macos, &mut self.ios]
    }

    fn executable(&mut self, exe: Option<&Path>, coverage: Option<ImportCoverage>) {
        let pe32 = exe.is_some_and(scanner::is_x86_pe32_exe);
        for p in self.each() {
            if p.evidence.is_none() {
                p.reasons.clear();
            }
            if pe32 {
                p.issue(Pe32, PE32_REASON, true);
            } else if exe.is_none() {
                p.issue(
                    NoExecutable,
                    "No supported Windows executable found. Select the game executable.",
                    true,
                );
            } else {
                if p.tier == Untested {
                    p.tier = Experimental;
                    p.reasons.insert(
                        0,
                        "Static inspection only. Gameplay on this build is untested.".into(),
                    );
                }
                p.import_coverage = coverage.clone().filter(|c| c.total > 0);
            }
        }
    }

    fn audit(&mut self, report: &GameAuditReport) {
        let imp = &report.imports;
        let main = report.main_exe.as_ref().map(|s| {
            if report.game_dir.is_file() {
                report.game_dir.clone()
            } else {
                report.game_dir.join(s)
            }
        });
        self.executable(
            main.as_deref(),
            Some(ImportCoverage {
                resolved: imp.resolved_total,
                total: imp.total_imports,
            }),
        );
        let mut apis: Vec<String> = report
            .graphics
            .detected_apis
            .iter()
            .filter_map(|api| match api.as_str() {
                "D3D11" | "D3D12" | "OpenGL" | "Vulkan" => Some(api.to_lowercase()),
                "D3D8" | "D3D9" => Some("d3d8_9".into()),
                _ => None,
            })
            .collect();
        apis.dedup();
        for p in self.each() {
            if !apis.is_empty() {
                p.graphics_apis = apis.clone();
            }
            if !report.anti_tamper.kernel_driver_imports.is_empty() {
                p.issue(
                    Anticheat,
                    "Windows kernel driver imports detected. Kernel anti-cheat is unsupported.",
                    true,
                );
            }
            if matches!(
                report.anti_tamper.worst_verdict,
                crate::anticheat::AntiCheatVerdict::CompatibleViaRuntimeUnpack
            ) {
                p.issue(Drm,"Possible packed executable. Runtime unpacking and DRM compatibility need a live test.",false);
            }
            let missing = imp.unresolved_count + imp.resolved_failing + imp.resolved_stub;
            if missing > 0 {
                p.issue(MissingApis,format!("{missing} missing, failing or stubbed imports. Review audit-game for details."),false);
            }
            if !apis.is_empty()
                && apis
                    .iter()
                    .all(|a| matches!(a.as_str(), "opengl" | "d3d8_9"))
            {
                p.issue(UnsupportedGpuApi,"Only unsupported graphics imports found. Select a Direct3D 11/12 or Vulkan build.",true);
            }
        }
    }

    fn ios_requirements(&mut self, capture: Option<&capture::Summary>) {
        let ios = &mut self.ios;
        if ios.graphics_apis.iter().any(|a| a == "vulkan") {
            ios.issue(
                MissingMoltenvk,
                "Supply an external libMoltenVK.dylib or MoltenVK.xcframework for iOS.",
                false,
            );
        }
        if let Some(summary) = capture {
            if let Some(reason) = summary.compatibility_issue() {
                ios.issue(
                    UnsupportedIosShaderRecipe,
                    format!("Incompatible iOS shader capture: {reason}"),
                    true,
                );
            }
        } else if ios
            .graphics_apis
            .iter()
            .any(|a| matches!(a.as_str(), "d3d11" | "d3d12"))
        {
            ios.issue(
                NoIosShaderCapture,
                "Requires a Mac shader capture before packaging for iOS",
                false,
            );
        }
    }
}

pub(crate) fn listing(store: &str, game: &Value) -> Platforms {
    let installed = game["installed"].as_bool().unwrap_or(false);
    let mut out = Platforms::catalog(
        &CATALOG,
        store,
        game["app_id"].as_str().unwrap_or_default(),
        game["title"].as_str().unwrap_or_default(),
        installed,
        game["installed_version"]
            .as_str()
            .or_else(|| game["version"].as_str())
            .unwrap_or_default(),
    );
    if installed {
        if let (Some(root), Some(rel)) =
            (game["install_path"].as_str(), game["executable"].as_str())
        {
            if Path::new(rel)
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
            {
                let exe = Path::new(root).join(rel);
                if scanner::is_x86_pe32_exe(&exe) || scanner::is_valid_x64_pe_file(&exe) {
                    out.executable(Some(&exe), None);
                }
            }
        }
    }
    out
}

pub(crate) fn discovered(game: &steam_library::InstalledGameEntry) -> Platforms {
    let store = if matches!(game.source, steam_library::GameLibrarySource::HeroicEpic) {
        "epic"
    } else {
        "steam"
    };
    let mut out = Platforms::catalog(
        &CATALOG,
        store,
        &game.app_id,
        &game.name,
        true,
        &game.build_id,
    );
    if game.platform == "Windows x86 (PE32)" {
        for p in out.each() {
            p.issue(Pe32, PE32_REASON, true);
        }
        return out;
    }
    out.executable(
        game.primary_exe.as_deref(),
        Some(ImportCoverage {
            resolved: game.resolved_imports,
            total: game.total_imports,
        }),
    );
    out
}

pub(crate) fn audited(report: &GameAuditReport) -> Platforms {
    let root = if report.game_dir.is_file() {
        report.game_dir.parent().unwrap_or(Path::new("."))
    } else {
        &report.game_dir
    };
    let acquired = steam_library::load_acquire_manifest_in_dir(root)
        .ok()
        .flatten();
    let a = acquired.as_ref();
    let mut out = Platforms::catalog(
        &CATALOG,
        a.map_or("steam", |m| m.store.as_str()),
        a.map(|m| m.app_id.as_str())
            .or(report.steam_app_id.as_deref())
            .unwrap_or_default(),
        a.and_then(|m| m.title.as_deref()).unwrap_or_default(),
        true,
        a.and_then(|m| m.version.as_deref()).unwrap_or_default(),
    );
    out.audit(report);
    out.ios_requirements(None);
    out
}

pub fn inspect(
    root: &Path,
    target: &str,
    requested: Option<&str>,
    capture_dir: Option<&Path>,
    boot: Option<&Path>,
) -> Result<CompatibilityReport> {
    let mut input = PathBuf::from(target);
    let local = input.exists();
    let base = if input.is_file() {
        input.parent().unwrap_or(Path::new("."))
    } else {
        &input
    };
    let acquired = if local {
        steam_library::load_acquire_manifest_in_dir(base)?
    } else {
        None
    };
    let manifest = if local {
        fs::read_to_string(base.join("game.toml"))
            .ok()
            .map(|s| port_manifest::GameManifest::parse(&s))
    } else {
        None
    };
    let a = acquired.as_ref();
    let steam = if local {
        manifest
            .as_ref()
            .and_then(|m| m.steam_app_id.clone())
            .or_else(|| audit_game::read_steam_appid(&input))
    } else {
        None
    };
    let inferred = a
        .map(|m| m.store.as_str())
        .or_else(|| manifest.as_ref()?.store.as_deref())
        .unwrap_or_else(|| {
            if steam.is_some() || target.parse::<u32>().is_ok() {
                "steam"
            } else if local {
                "local"
            } else {
                "epic"
            }
        });
    let store = requested.unwrap_or(inferred);
    ensure!(
        requested.is_none() || matches!(store, "steam" | "epic"),
        "expected --store steam or epic"
    );
    ensure!(
        a.is_none() || inferred == store,
        "store does not match acquisition manifest"
    );
    let id = if local {
        a.map(|m| m.app_id.clone())
            .or_else(|| manifest.as_ref()?.app_id.clone())
            .or(steam)
            .unwrap_or_default()
    } else {
        ensure!(
            steam_library::is_valid_app_id(target)
                && (store != "steam" || steam_library::is_numeric_steam_app_id(target)),
            "expected an existing path or valid store app ID"
        );
        target.to_owned()
    };
    let game = if local {
        Value::Null
    } else {
        crate::store::installed_game(store, &id)?.unwrap_or_default()
    };
    if let Some(dir) = game["install_path"].as_str() {
        input = dir.into();
    }
    let installed = input.exists();
    let records = match fs::read_to_string(root.join("db/compatibility.tsv")) {
        Ok(raw) => parse_catalog(&raw)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !crate::runtime_sdk::is_sdk(root) => {
            parse_catalog(EMBEDDED)?
        }
        Err(e) => return Err(e.into()),
    };
    let title = a
        .and_then(|m| m.title.clone())
        .or_else(|| manifest.as_ref()?.name.clone())
        .or_else(|| game["title"].as_str().map(String::from))
        .or_else(|| {
            records
                .iter()
                .find(|r| r.store == store && r.id == id)
                .map(|r| r.title.clone())
        })
        .unwrap_or_else(|| {
            input
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        });
    let version = a
        .and_then(|m| m.version.as_deref())
        .or_else(|| game["version"].as_str())
        .unwrap_or_default();
    let mut compatibility = Platforms::catalog(&records, store, &id, &title, installed, version);
    if installed {
        let files = scanner::collect_windows_exes(&input)?;
        let explicit = manifest
            .as_ref()
            .and_then(|m| m.exe.as_deref())
            .or_else(|| a?.executable.as_deref())
            .or_else(|| game["executable"].as_str())
            .and_then(|name| files.iter().find(|f| **f == input.join(name)));
        let exe = explicit
            .cloned()
            .or_else(|| audit_game::select_primary_exe(&input, &files, None));
        if let Some(exe) = exe.as_ref().filter(|p| !scanner::is_x86_pe32_exe(p)) {
            let opts = audit_game::AuditGameOptions {
                main_exe: Some(exe.clone()),
                ..Default::default()
            };
            let audit = audit_game::audit_game_dir(&input, &Win32Database::runtime(root)?, &opts)?;
            compatibility.audit(&audit);
            #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
            {
                let scan = crate::readiness::analyze(exe, &root.join("db"))?;
                let findings = scan
                    .data
                    .get("ranked_findings")
                    .and_then(|v| v.as_array())
                    .unwrap_or_default();
                for p in compatibility.each() {
                    if findings
                        .iter()
                        .any(|f| f.get("kind").and_then(|k| k.as_str()) == Some("unimplemented"))
                    {
                        p.issue(UnimplementedInstructions,"Potential unsupported CPU instructions. Check readiness for sites and confirm with a boot report.",false);
                    }
                    if findings
                        .iter()
                        .any(|f| f.get("kind").and_then(|k| k.as_str()) == Some("missing"))
                        && !p.blockers.contains(&MissingApis)
                    {
                        p.issue(
                            MissingApis,
                            "Missing imports in the executable or a dependency. Check readiness.",
                            false,
                        );
                    }
                }
            }
        } else {
            compatibility.executable(exe.as_deref(), None);
        }
    }
    let capture = capture_dir
        .map(|dir| {
            capture::Sources::discover(
                dir,
                &PathBuf::from(std::env::var_os("HOME").unwrap_or_default()),
            )?
            .inspect()
        })
        .transpose()?;
    if a.is_some_and(|m| m.requires_steamworks) {
        for p in compatibility.each() {
            p.issue(
                RequiresLiveStoreAuth,
                "Steamworks is required. Start Steam and sign in to verify ownership.",
                false,
            );
        }
    }
    if installed || capture.is_some() {
        compatibility.ios_requirements(capture.as_ref());
    }
    if let Some(file) = boot {
        let report: Value = serde_json::from_slice(&fs::read(file)?)?;
        let hits = report["unimplemented_instructions"]["total_hits"]
            .as_u64()
            .context("expected unimplemented_instructions.total_hits in boot report")?;
        let platform = match report["platform"].as_str().unwrap_or("macos") {
            "macos" => &mut compatibility.macos,
            "ios" => &mut compatibility.ios,
            other => anyhow::bail!("unknown boot platform {other}"),
        };
        platform.hits(hits);
    }
    Ok(CompatibilityReport {
        schema_version: 1,
        store: store.into(),
        app_id: id,
        title,
        installed,
        compatibility,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{bundle_common::TempDirGuard, win32_db::test_pe_fixture::build_synthetic_pe};
    use dxil_metal::{
        manifest::ManifestWriter,
        pso_manifest::{encode_framed_payload, encode_recipe, PsoRecipe, RayStateRecipe},
        ShaderStage,
    };
    use serde_json::json;

    fn root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    #[test]
    fn static_caps_pe32_and_driver_imports() -> Result<()> {
        let tmp = TempDirGuard::create_unique("compat-exe")?;
        let exe = tmp.path().join("test.exe");
        let scan = || {
            inspect(&root(), tmp.path().to_str().unwrap(), None, None, None)
                .map(|r| r.compatibility.macos)
        };
        assert!(scan()?.blockers.contains(&NoExecutable));
        let mut bytes = build_synthetic_pe(false, &[0xc3], &[], false);
        fs::write(&exe, &bytes)?;
        let p = scan()?;
        assert_eq!(p.tier, Experimental);
        assert!(p.import_coverage.is_none());
        let pe = u32::from_le_bytes(bytes[60..64].try_into()?) as usize;
        bytes[pe + 4..pe + 6].copy_from_slice(&0x14cu16.to_le_bytes());
        bytes[pe + 24..pe + 26].copy_from_slice(&0x10bu16.to_le_bytes());
        fs::write(&exe, bytes)?;
        let p = scan()?;
        assert_eq!(p.tier, Blocked);
        assert_eq!(p.blockers, [Pe32]);
        fs::write(
            &exe,
            build_synthetic_pe(
                false,
                &[0xc3],
                &[("ADVAPI32.dll", &["CreateServiceW"])],
                false,
            ),
        )?;
        let p = scan()?;
        assert_eq!(p.tier, Blocked);
        assert!(p.blockers.contains(&Anticheat));
        Ok(())
    }

    #[test]
    fn evidence_platform_and_boot_report() -> Result<()> {
        let row = CATALOG.iter().find(|r| r.rating.tier == Boots).unwrap();
        let ratings = Platforms::catalog(&CATALOG, &row.store, &row.id, "", false, "");
        assert_eq!(ratings.macos.tier, Boots);
        assert_eq!(ratings.ios.tier, Untested);
        let header = EMBEDDED.lines().next().unwrap();
        let t = TempDirGuard::create_unique("compat-evidence")?;
        fs::create_dir(t.path().join("db"))?;
        let catalog=format!("{header}\nepic\tfixture\tFixture\tmacos\tverified\t1\t\t2\tARM64\tfixture.md\t0\td3d12\tTest run\t-\n");
        assert!(validate_catalog(&catalog.replace("\t0\t", "\t1\t")).is_err());
        fs::write(t.path().join("db/compatibility.tsv"), catalog)?;
        let boot = t.path().join("boot.json");
        fs::write(&boot, r#"{"unimplemented_instructions":{"total_hits":2}}"#)?;
        let report = inspect(t.path(), "fixture", Some("epic"), None, Some(&boot))?;
        assert_eq!(report.compatibility.macos.tier, Experimental);
        assert!(report
            .compatibility
            .macos
            .blockers
            .contains(&UnimplementedInstructions));
        assert_eq!(report.compatibility.ios.tier, Untested);
        Ok(())
    }

    #[test]
    fn ios_capture_and_vulkan_requirements() -> Result<()> {
        let t = TempDirGuard::create_unique("compat-capture")?;
        let exe = t.path().join("test.exe");
        fs::write(
            &exe,
            build_synthetic_pe(
                false,
                &[0xc3],
                &[
                    ("d3d11.dll", &["D3D11CreateDevice"]),
                    ("vulkan-1.dll", &["vkCreateInstance"]),
                ],
                false,
            ),
        )?;
        let scan = |capture| {
            inspect(&root(), exe.to_str().unwrap(), None, capture, None).map(|r| r.compatibility)
        };
        let ios = scan(None)?.ios;
        assert!(ios.blockers.contains(&NoIosShaderCapture));
        assert!(ios.blockers.contains(&MissingMoltenvk));
        ManifestWriter::open(t.path().join("manifest"))?.record_opengl(
            "void main(){}",
            ShaderStage::Compute,
            false,
        )?;
        let clean = scan(Some(t.path()))?;
        assert!(!clean.ios.blockers.contains(&NoIosShaderCapture));
        assert!(!clean.ios.blockers.contains(&UnsupportedIosShaderRecipe));
        let ray = PsoRecipe::Raytracing {
            state: Box::new(RayStateRecipe {
                ty: 3,
                ..Default::default()
            }),
        };
        let recipes = t.path().join(dxil_metal::precompiled::RECIPES);
        fs::create_dir_all(&recipes)?;
        fs::write(
            recipes.join("records.p2m"),
            encode_framed_payload(&encode_recipe(&ray)),
        )?;
        let bad = scan(Some(t.path()))?;
        assert_eq!(bad.ios.tier, Blocked);
        assert!(bad.ios.reasons.join(" ").contains("Raytracing"));
        assert_eq!(bad.macos.tier, Experimental);
        Ok(())
    }

    #[test]
    fn listings_include_platforms() {
        for (op, installed) in [("list-owned", false), ("list-installed", true)] {
            let req = crate::store::Request {
                op: op.into(),
                store: "epic".into(),
                ..Default::default()
            };
            let data = req.listing(
                "fixture",
                true,
                vec![],
                vec![json!({"app_id":"untested","installed":installed})],
            );
            for platform in ["macos", "ios"] {
                let p = &data["games"][0]["compatibility"][platform];
                assert_eq!(p["tier"], "untested");
                if !installed {
                    assert_eq!(
                        p["reasons"],
                        json!(["Not installed; static inspection pending"])
                    );
                }
            }
        }
    }
}
