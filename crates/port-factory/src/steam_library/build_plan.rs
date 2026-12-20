//! Resolve one launch contract before either packager starts copying files.
use super::acquire_manifest::{is_safe_relative_path, safe_env_entry};
use super::{
    apply_post_install, format_game_toml_args, is_numeric_steam_app_id, redact_launch_args,
    sanitize_acquire_manifest_json, sanitize_game_title, AcquireManifest, GameLibrarySource,
    InstalledGameEntry, PostInstallSummary, ACQUIRE_MANIFEST_FILENAME,
};
use crate::audit_game::select_primary_exe;
use crate::scanner::{collect_pe_files, probe_x64_pe_file};
use anyhow::{ensure, Context, Result};
use port_manifest::GameManifest;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(crate) struct BuildInput<'a> {
    pub workspace: Option<&'a Path>,
    pub library: Option<&'a InstalledGameEntry>,
    pub exe: Option<&'a str>,
    pub manifest: Option<&'a Path>,
    pub title: Option<&'a str>,
    pub bundle_id: Option<&'a str>,
}

pub(crate) struct BuildPlan {
    pub manifest: GameManifest,
    pub manifest_path: Option<PathBuf>,
    pub clean_title: String,
    pub exec_ident: String,
    pub bundle_id: String,
    pub build_id: String,
    pub exe_rel: String,
    pub acquisition: Option<AcquireManifest>,
    sanitized_json: Option<String>,
    pub(super) replay_toml: Option<String>,
}

pub(super) fn repo_manifest(
    workspace_root: &Path,
    app_id: &str,
    exe_rel: &str,
) -> Option<(PathBuf, GameManifest)> {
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

    let mut matched = None;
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
            matched = Some((manifest_path, parsed));
            if by_id {
                break;
            }
        }
    }

    matched
}

// Store fingerprints need not be numeric. Preserve them in the acquisition JSON,
// but use a numeric bundle version on both platforms.
pub(crate) fn bundle_version(build: &str) -> &str {
    let build = build.trim();
    if build.split('.').count() <= 3
        && build
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
    {
        build
    } else {
        "1"
    }
}

fn component(raw: &str) -> String {
    raw.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .to_ascii_lowercase()
}

pub(super) fn bundle_identifier(store: Option<&str>, id: Option<&str>, fallback: &str) -> String {
    let store = component(store.unwrap_or_default());
    let id = component(id.unwrap_or_default());
    let store = if store.is_empty() {
        "standalone"
    } else {
        &store
    };
    let id = if id.is_empty() || id == "custom" {
        component(fallback)
    } else {
        id
    };
    format!(
        "com.portfactory.{store}.{}",
        if id.is_empty() { "app" } else { &id }
    )
}

fn flag(arg: &str) -> Option<String> {
    arg.starts_with('-')
        .then(|| arg.split('=').next().unwrap().to_ascii_lowercase())
}

pub(super) fn merge_launch(manifest: &mut GameManifest, acq: Option<&AcquireManifest>) {
    let (mut args, _) = redact_launch_args(&manifest.split_args());
    manifest.launch_env.retain(|k, v| safe_env_entry(k, v));
    if let Some(acq) = acq {
        let curated: Vec<_> = args.iter().filter_map(|s| flag(s)).collect();
        let mut incoming = acq.launch_args.iter().peekable();
        while let Some(arg) = incoming.next() {
            if flag(arg).is_some_and(|f| curated.contains(&f)) {
                if !arg.contains('=') && incoming.peek().is_some_and(|v| !v.starts_with('-')) {
                    incoming.next();
                }
            } else {
                args.push(arg.clone());
            }
        }
        for (key, value) in &acq.launch_env {
            manifest
                .launch_env
                .entry(key.clone())
                .or_insert_with(|| value.clone());
        }
        if manifest.working_dir.is_none() {
            manifest.working_dir = acq.working_dir.clone();
        }
        if !acq.store.is_empty() {
            if manifest
                .store
                .as_ref()
                .is_some_and(|store| !store.eq_ignore_ascii_case(&acq.store))
            {
                manifest.app_id = None;
            }
            manifest.store = Some(acq.store.clone());
            manifest.steam_app_id = acq.steam_app_id().map(str::to_owned);
        }
        if !acq.app_id.is_empty() && !acq.app_id.eq_ignore_ascii_case("custom") {
            manifest.app_id = Some(acq.app_id.clone());
        }
    }
    manifest.args = format_game_toml_args(&args);
}

pub(crate) fn valid_exe(root: &Path, rel: &str) -> Option<PathBuf> {
    let rel = rel.replace('\\', "/");
    if !is_safe_relative_path(&rel) {
        return None;
    }
    let file = root.join(rel);
    (file.extension()?.eq_ignore_ascii_case("exe")
        && file
            .canonicalize()
            .ok()?
            .starts_with(root.canonicalize().ok()?)
        && !probe_x64_pe_file(&file)?.is_dll)
        .then_some(file)
}

pub(super) fn preferred_exe(
    root: &Path,
    curated: &GameManifest,
    acq: Option<&AcquireManifest>,
) -> Option<PathBuf> {
    curated
        .exe
        .as_deref()
        .and_then(|s| valid_exe(root, s))
        .or_else(|| valid_exe(root, acq?.executable.as_deref()?))
}

impl BuildPlan {
    pub fn resolve(root: &Path, input: BuildInput<'_>) -> Result<Self> {
        let path = root.join(ACQUIRE_MANIFEST_FILENAME);
        let (acquisition, sanitized_json) = if path.try_exists()? {
            let (acq, json) = sanitize_acquire_manifest_json(&fs::read_to_string(&path)?)
                .with_context(|| format!("reading {}", path.display()))?;
            (Some(acq), Some(json))
        } else {
            (None, None)
        };
        let acq = acquisition.as_ref();
        let sibling = root.join("game.toml");
        let mut manifest_path = input
            .manifest
            .map(Path::to_owned)
            .or_else(|| sibling.is_file().then_some(sibling));
        let source_toml = manifest_path
            .as_ref()
            .map(|file| {
                fs::read_to_string(file).with_context(|| format!("reading {}", file.display()))
            })
            .transpose()?;
        let mut manifest = source_toml
            .as_deref()
            .map(GameManifest::parse)
            .unwrap_or_default();
        if input.manifest.is_some() {
            if let Some(id) = manifest
                .steam_app_id
                .as_deref()
                .filter(|id| is_numeric_steam_app_id(id))
            {
                ensure!(
                    acq.is_none_or(|a| a.steam_app_id() == Some(id)),
                    "explicit game.toml Steam AppID conflicts with {ACQUIRE_MANIFEST_FILENAME}"
                );
            }
        }
        // A CLI selection is binding. Stale hints in an install may fall back to discovery.
        let explicit = input
            .exe
            .or_else(|| input.manifest.and(manifest.exe.as_deref()));
        let mut exe = if let Some(rel) = explicit {
            valid_exe(root, rel).with_context(|| {
                format!(
                    "parsing primary PE {rel}: expected a PE32+ executable inside {}",
                    root.display()
                )
            })?
        } else if let Some(file) =
            preferred_exe(root, &manifest, acq).or_else(|| input.library?.primary_exe.clone())
        {
            file
        } else {
            select_primary_exe(root, &collect_pe_files(root)?, None)
                .with_context(|| format!("no Windows PE32+ executable in {}", root.display()))?
        };

        let appid_file = crate::audit_game::read_steam_appid(root);
        let library_id = input
            .library
            .map(|g| g.app_id.as_str())
            .filter(|id| !id.is_empty() && !id.eq_ignore_ascii_case("custom"));
        let epic = input
            .library
            .is_some_and(|g| matches!(g.source, GameLibrarySource::HeroicEpic));
        let steam = match acq {
            Some(a) => a.steam_app_id(),
            None if epic => None,
            None => library_id
                .or(appid_file.as_deref())
                .filter(|id| is_numeric_steam_app_id(id)),
        };
        if manifest_path.is_none() {
            if let Some((path, curated)) = input.workspace.and_then(|ws| {
                repo_manifest(
                    ws,
                    steam.unwrap_or("custom"),
                    &exe.strip_prefix(root).ok()?.to_string_lossy(),
                )
            }) {
                if input.exe.is_none() {
                    if let Some(file) = curated.exe.as_deref().and_then(|s| valid_exe(root, s)) {
                        exe = file;
                    }
                }
                manifest_path = Some(path);
                manifest = curated;
            }
        }
        let exe_rel = exe
            .strip_prefix(root)?
            .to_str()
            .context("expected UTF-8 game path")?
            .to_owned();
        let title = input
            .title
            .or_else(|| acq?.title.as_deref())
            .or(manifest.name.as_deref())
            .or_else(|| input.library.map(|g| g.name.as_str()))
            .or_else(|| root.file_name()?.to_str())
            .unwrap_or("ConvertedGame")
            .to_owned();
        let clean_title = sanitize_game_title(&title);
        let mut exec_ident: String = clean_title
            .chars()
            .filter(char::is_ascii_alphanumeric)
            .collect();
        if exec_ident.is_empty() {
            exec_ident = "ConvertedGame".into();
        }
        let fallback = manifest
            .id
            .as_deref()
            .or_else(|| exe.file_stem()?.to_str())
            .unwrap_or(&exec_ident)
            .to_owned();
        if manifest_path.is_none() {
            manifest.id = Some(exec_ident.to_ascii_lowercase());
            manifest.win_dir = Some(format!("C:\\Games\\{exec_ident}"));
            manifest.log_name = Some(format!("{exec_ident}.log"));
            manifest.preferred_base_retry = Some(false);
        }
        manifest.name = Some(title);
        manifest.exe = Some(exe_rel.clone());
        merge_launch(&mut manifest, acq);
        if manifest.store.is_none() {
            if epic {
                manifest.store = Some("epic".into());
            } else if steam.is_some() || manifest.steam_app_id.is_some() {
                manifest.store = Some("steam".into());
            }
        }
        let is_steam = manifest
            .store
            .as_deref()
            .is_some_and(|s| s.eq_ignore_ascii_case("steam"));
        if manifest.app_id.is_none() {
            manifest.app_id = if is_steam {
                manifest
                    .steam_app_id
                    .clone()
                    .or_else(|| steam.map(str::to_owned))
            } else {
                library_id.map(str::to_owned)
            };
        }
        manifest.steam_app_id = manifest
            .app_id
            .clone()
            .filter(|id| is_steam && is_numeric_steam_app_id(id));

        let parent = exe_rel.rsplit_once('/').map_or(".", |(dir, _)| dir);
        let cwd = manifest
            .working_dir
            .as_deref()
            .unwrap_or(parent)
            .replace('\\', "/");
        let dir = root.join(&cwd);
        ensure!(
            is_safe_relative_path(&cwd)
                && dir.is_dir()
                && dir.canonicalize()?.starts_with(root.canonicalize()?),
            "expected working_dir inside the installed game"
        );
        manifest.working_dir = Some(cwd);
        let bundle_id = input.bundle_id.map(str::to_owned).unwrap_or_else(|| {
            bundle_identifier(
                manifest.store.as_deref(),
                manifest.app_id.as_deref(),
                &fallback,
            )
        });
        let build_id = acq
            .and_then(|a| a.version.clone())
            .or_else(|| input.library.map(|g| g.build_id.clone()))
            .unwrap_or_else(|| "1".into());
        // Sealed captures bind the original game.toml. Retain it only when the
        // resolved settings differ solely by implicit name and cwd defaults.
        let replay_toml = source_toml.filter(|text| {
            if input.manifest.is_none() || acq.is_some() {
                return false;
            }
            let mut original = GameManifest::parse(text);
            original.name.get_or_insert_with(|| clean_title.clone());
            original
                .working_dir
                .get_or_insert_with(|| parent.to_owned());
            original == manifest
        });
        Ok(Self {
            replay_toml,
            manifest,
            manifest_path,
            clean_title,
            exec_ident,
            bundle_id,
            build_id,
            exe_rel,
            acquisition,
            sanitized_json,
        })
    }

    /// Run after copying or optimizing the payload. Never open source files for writing.
    pub fn stage_metadata(&self, resources: &Path) -> Result<PostInstallSummary> {
        let game = resources.join("Game");
        for dir in [resources, game.as_path()] {
            for name in [
                ACQUIRE_MANIFEST_FILENAME,
                "steam_appid.txt",
                "steam_registry.tsv",
            ] {
                let path = dir.join(name);
                if path.is_symlink() || path.try_exists()? {
                    fs::remove_file(path)?;
                }
            }
            if let Some(json) = &self.sanitized_json {
                fs::write(dir.join(ACQUIRE_MANIFEST_FILENAME), json)?;
            }
        }
        let copied = game.join("game.toml");
        if copied.is_file() || copied.is_symlink() {
            fs::remove_file(&copied)?;
            fs::copy(resources.join("game.toml"), &copied)?;
        }
        let post = apply_post_install(
            &game,
            self.manifest.steam_app_id.as_deref().unwrap_or("0"),
            resources,
        )?;
        fs::copy(
            resources.join("steam_registry.tsv"),
            game.join("steam_registry.tsv"),
        )?;
        if self.manifest.steam_app_id.is_some() {
            fs::copy(
                resources.join("steam_appid.txt"),
                game.join("steam_appid.txt"),
            )?;
        }
        Ok(post)
    }
}
