//! Store-agnostic `port-acquire-manifest.json` (schema v1) reader, secret redactor,
//! and `game.toml` argument formatter.
//!
//! Consumed by the macOS and iOS bundlers (and validated by `bundle-verify` when
//! bundled in `Contents/Resources/port-acquire-manifest.json`) so installs acquired from
//! any storefront (`epic`, `steam`, `gog`, etc.) preserve their store, app ID, deterministic
//! primary executable, build version, non-secret launch arguments, and redistributable metadata.

use crate::json_output::{parse_json, JsonValue};
use anyhow::{anyhow, bail, Context, Result};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

/// Standard filename written by `tools/port-acquire` in the game install directory
/// and mirrored into `<App>.app/Contents/Resources/port-acquire-manifest.json`.
pub const ACQUIRE_MANIFEST_FILENAME: &str = "port-acquire-manifest.json";

/// Supported schema version for `port-acquire-manifest.json`.
pub const ACQUIRE_MANIFEST_SCHEMA_VERSION: u64 = 1;

const OFFLINE_USER: &str = "-epicuserid=Default-Epic-User";

// Match both -flag=value and -flag value with the same credential vocabulary.
fn secret_name(name: &str) -> bool {
    let compact = name.to_ascii_lowercase().replace(['-', '_'], "");
    [
        "auth",
        "token",
        "password",
        "secret",
        "cookie",
        "credential",
        "exchangecode",
        "session",
        "apikey",
        "epicuserid",
        "epicusername",
        "epicaccountid",
        "epicdisplayname",
    ]
    .iter()
    .any(|word| compact.contains(word))
        || compact.ends_with("sid")
        || name.to_ascii_lowercase().starts_with("sid_")
}

pub(super) fn safe_env_entry(key: &str, value: &str) -> bool {
    !key.is_empty()
        && key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        && !secret_name(key)
        && !value.contains(char::is_control)
        && !value.split_whitespace().any(|part| {
            let lower = part.to_ascii_lowercase();
            lower == "bearer"
                || lower.starts_with("eyj") && part.matches('.').count() == 2
                || secret_name(part)
        })
}

/// One redistributable entry recorded in `port-acquire-manifest.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AcquireRedistItem {
    pub id: String,
    pub name: String,
    pub category: String,
    pub relative_path: Option<String>,
    pub native_in_win32_rt: bool,
    pub notes: String,
}

/// Parsed schema-v1 `port-acquire-manifest.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AcquireManifest {
    pub schema_version: u64,
    pub store: String,
    pub app_id: String,
    pub title: Option<String>,
    pub version: Option<String>,
    pub executable: Option<String>,
    pub working_dir: Option<String>,
    pub launch_env: BTreeMap<String, String>,
    /// Launch arguments after defense-in-depth secret redaction.
    pub launch_args: Vec<String>,
    /// `true` if either launch field contained unredacted credentials.
    pub had_unredacted_secrets: bool,
    pub requires_eos: bool,
    pub requires_steamworks: bool,
    pub redistributables: Vec<AcquireRedistItem>,
}

impl AcquireManifest {
    /// Returns `true` when `store` identifies Steam (case-insensitive).
    pub fn is_steam_store(&self) -> bool {
        self.store.trim().eq_ignore_ascii_case("steam")
    }

    /// Returns the numeric Steam AppID if and only if this manifest belongs to Steam
    /// and `app_id` is a valid positive integer ID.
    pub fn steam_app_id(&self) -> Option<&str> {
        if self.is_steam_store() && is_numeric_steam_app_id(&self.app_id) {
            Some(self.app_id.trim())
        } else {
            None
        }
    }

    /// Format sanitized `launch_args` into a `[runtime].args` string compatible with
    /// `port_manifest::GameManifest::split_args()`.
    pub fn formatted_runtime_args(&self) -> Option<String> {
        format_game_toml_args(&self.launch_args)
    }
}

/// Returns `true` for valid positive numeric Steam AppIDs (rejecting `"custom"`, `"0"`,
/// empty strings, and non-numeric storefront IDs such as Epic hex IDs).
pub fn is_numeric_steam_app_id(raw: &str) -> bool {
    let t = raw.trim();
    !t.is_empty() && t != "0" && t.chars().all(|c| c.is_ascii_digit())
}

/// Returns `true` when `raw` is a safe storefront application identifier
/// (ASCII alphanumeric plus `-`, `_`, `.`, `:`, max 128 chars, no `..` traversal).
pub fn is_valid_app_id(raw: &str) -> bool {
    let t = raw.trim();
    !t.is_empty()
        && t.len() <= 128
        && !t.contains("..")
        && t.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
}

/// Returns `true` when `raw` is a safe storefront name (ASCII alphanumeric plus `-`, `_`, max 64 chars).
pub fn is_valid_store_name(raw: &str) -> bool {
    let t = raw.trim();
    !t.is_empty()
        && t.len() <= 64
        && t.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// Returns `true` when `rel` is a safe relative executable path inside the game install directory
/// (no absolute paths, drive prefixes, control characters, or `..` components).
pub(super) fn is_safe_relative_path(rel: &str) -> bool {
    let t = rel.trim();
    if t.is_empty() || t.starts_with('/') || t.starts_with('\\') {
        return false;
    }
    if t.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return false;
    }
    // Reject Windows drive-letter prefixes like `C:...`
    let bytes = t.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return false;
    }
    !t.split('/').any(|seg| seg == "..")
}

/// Defense-in-depth secret/token flag redaction for `launch_args`.
/// Returns `(sanitized_args, redacted_flag_names)`.
pub fn redact_launch_args(args: &[String]) -> (Vec<String>, Vec<String>) {
    let mut sanitized = Vec::with_capacity(args.len());
    let mut redacted = Vec::new();
    let mut args = args.iter().peekable();
    while let Some(arg) = args.next() {
        let normalized = arg.trim().trim_matches(['"', '\'']);
        let flag = normalized
            .split(['=', ' ', '\t'])
            .next()
            .unwrap_or_default();
        if flag.starts_with('-') && secret_name(flag) {
            let separate = normalized == flag;
            let value = if separate
                && args.peek().is_some_and(|v| {
                    !(v.starts_with('-') && secret_name(v.split('=').next().unwrap_or_default()))
                }) {
                args.next().map(String::as_str)
            } else {
                normalized.split_once('=').map(|(_, v)| v)
            };
            if flag.eq_ignore_ascii_case("-epicuserid") {
                sanitized.push(OFFLINE_USER.to_string());
                if value == Some("Default-Epic-User") {
                    continue;
                }
            }
            redacted.push(flag.to_ascii_lowercase());
            continue;
        }
        sanitized.push(arg.clone());
    }
    (sanitized, redacted)
}

/// Normalize one CLI argument token for `GameManifest::split_args()` in `game.toml`.
///
/// `GameManifest::split_args()` splits on whitespace outside `"` quotes and strips `"`
/// delimiters. Avoid double-quoting tokens that already carry surrounding quotes or
/// embedded `"..."` segments.
fn format_game_toml_arg(arg: &str) -> String {
    let mut token = arg;
    let bytes = token.as_bytes();
    if bytes.len() >= 2
        && bytes[0] == bytes[bytes.len() - 1]
        && (bytes[0] == b'"' || bytes[0] == b'\'')
    {
        token = &token[1..token.len() - 1];
    }

    let mut in_quotes = false;
    let mut unquoted_ws = false;
    for ch in token.chars() {
        if ch == '"' {
            in_quotes = !in_quotes;
        } else if ch.is_whitespace() && !in_quotes {
            unquoted_ws = true;
        }
    }

    if !unquoted_ws {
        token.to_string()
    } else {
        let cleaned = token.replace('"', "");
        format!("\"{cleaned}\"")
    }
}

/// Format a list of launch arguments into a single `game.toml` `[runtime].args` string
/// compatible with `GameManifest::split_args()`. Returns `None` when empty.
pub fn format_game_toml_args(args: &[String]) -> Option<String> {
    let parts: Vec<String> = args
        .iter()
        .filter(|a| !a.is_empty())
        .map(|a| format_game_toml_arg(a))
        .filter(|a| !a.is_empty())
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" "))
    }
}

fn non_empty_str(val: Option<&JsonValue>) -> Option<String> {
    val.and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn parse_acquire_manifest_value(root: &JsonValue) -> Result<AcquireManifest> {
    let entries = root
        .as_object()
        .context("port-acquire manifest root must be a JSON object")?;

    let schema_version = root
        .get("schema_version")
        .and_then(|v| match v {
            JsonValue::UInt(u) => Some(*u),
            JsonValue::Int(i) if *i >= 0 => Some(*i as u64),
            _ => None,
        })
        .ok_or_else(|| anyhow!("missing or invalid `schema_version` in port-acquire manifest"))?;
    if schema_version != ACQUIRE_MANIFEST_SCHEMA_VERSION {
        bail!(
            "unsupported port-acquire manifest schema_version={schema_version} (expected {ACQUIRE_MANIFEST_SCHEMA_VERSION})"
        );
    }

    let store = non_empty_str(root.get("store"))
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    if !store.is_empty() && !is_valid_store_name(&store) {
        bail!("invalid `store` in port-acquire manifest: {store:?}");
    }

    let app_id = non_empty_str(root.get("app_id")).unwrap_or_default();
    if !app_id.is_empty() && !is_valid_app_id(&app_id) {
        bail!("invalid `app_id` syntax in port-acquire manifest: {app_id:?}");
    }

    let title = non_empty_str(root.get("title"));
    let version = non_empty_str(root.get("version"));
    let executable = non_empty_str(root.get("executable")).map(|s| s.replace('\\', "/"));
    if let Some(ref exe) = executable {
        if !is_safe_relative_path(exe) {
            bail!("unsafe relative `executable` path in port-acquire manifest: {exe:?}");
        }
    }

    // Legendary can export an absolute cwd. Rebase only against the declared install.
    let working_dir = non_empty_str(root.get("working_dir"))
        .map(|v| v.replace('\\', "/"))
        .map(|dir| -> Result<String> {
            let install = non_empty_str(root.get("install_dir")).map(|v| v.replace('\\', "/"));
            let rel = install
                .as_deref()
                .and_then(|base| Path::new(&dir).strip_prefix(base).ok())
                .and_then(Path::to_str)
                .unwrap_or(&dir);
            let rel = if rel.is_empty() { "." } else { rel };
            if !is_safe_relative_path(rel) {
                bail!("unsafe working_dir in port-acquire manifest");
            }
            Ok(rel.to_string())
        })
        .transpose()?;

    for key in ["launch_args", "launch_env"] {
        if entries.iter().filter(|(k, _)| k == key).count() > 1 {
            bail!("duplicate {key} in port-acquire manifest");
        }
    }
    let mut raw_args = Vec::new();
    if let Some(value) = root.get("launch_args") {
        for arg in value.as_array().context("launch_args must be an array")? {
            raw_args.push(
                arg.as_str()
                    .context("launch_args must contain strings")?
                    .to_owned(),
            );
        }
    }
    let (launch_args, redacted_flags) = redact_launch_args(&raw_args);
    let mut had_unredacted_secrets = !redacted_flags.is_empty();
    let mut launch_env = BTreeMap::new();
    if let Some(value) = root.get("launch_env") {
        for (key, value) in value.as_object().context("launch_env must be an object")? {
            let value = value
                .as_str()
                .context("launch_env values must be strings")?;
            if safe_env_entry(key, value) {
                launch_env.insert(key.clone(), value.to_owned());
            } else {
                had_unredacted_secrets = true;
            }
        }
    }

    let compat = root.get("compatibility_signals");
    let requires_eos = compat
        .and_then(|c| c.get("requires_eos"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let requires_steamworks = compat
        .and_then(|c| c.get("requires_steamworks"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    let mut redistributables = Vec::new();
    if let Some(JsonValue::Array(items)) = root.get("redistributables") {
        for item in items {
            let id = non_empty_str(item.get("id")).unwrap_or_default();
            let name = non_empty_str(item.get("name")).unwrap_or_else(|| id.clone());
            let category = non_empty_str(item.get("category")).unwrap_or_default();
            let relative_path = non_empty_str(item.get("relative_path"));
            let native_in_win32_rt = item
                .get("native_in_win32_rt")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let notes = non_empty_str(item.get("notes")).unwrap_or_default();
            if !name.is_empty() || !id.is_empty() {
                redistributables.push(AcquireRedistItem {
                    id,
                    name,
                    category,
                    relative_path,
                    native_in_win32_rt,
                    notes,
                });
            }
        }
    }

    Ok(AcquireManifest {
        schema_version,
        store,
        app_id,
        title,
        version,
        executable,
        launch_args,
        working_dir,
        launch_env,
        had_unredacted_secrets,
        requires_eos,
        requires_steamworks,
        redistributables,
    })
}

/// Parse a schema-v1 `port-acquire-manifest.json` string.
pub fn parse_acquire_manifest(raw: &str) -> Result<AcquireManifest> {
    let root = parse_json(raw).map_err(|e| anyhow!("invalid JSON: {e}"))?;
    parse_acquire_manifest_value(&root)
}

/// Preserve store metadata while replacing launch data with portable, sanitized values.
pub fn sanitize_acquire_manifest_json(raw: &str) -> Result<(AcquireManifest, String)> {
    let mut root = parse_json(raw).map_err(|e| anyhow!("invalid JSON: {e}"))?;
    let manifest = parse_acquire_manifest_value(&root)?;
    if let JsonValue::Object(entries) = &mut root {
        for (key, value) in entries {
            *value = match key.as_str() {
                "launch_args" => JsonValue::Array(
                    manifest
                        .launch_args
                        .iter()
                        .cloned()
                        .map(JsonValue::Str)
                        .collect(),
                ),
                "launch_env" => JsonValue::Object(
                    manifest
                        .launch_env
                        .iter()
                        .map(|(k, v)| (k.clone(), JsonValue::Str(v.clone())))
                        .collect(),
                ),
                "redacted_auth_args" if manifest.had_unredacted_secrets => JsonValue::Bool(true),
                "install_dir" => JsonValue::Str(".".into()),
                "working_dir" => {
                    JsonValue::Str(manifest.working_dir.clone().unwrap_or_else(|| ".".into()))
                }
                _ => continue,
            };
        }
    }
    let mut rendered = root.to_json_pretty();
    rendered.push('\n');
    Ok((manifest, rendered))
}

/// Read and parse a `port-acquire-manifest.json` file from `path`.
pub fn load_acquire_manifest(path: &Path) -> Result<AcquireManifest> {
    let raw = fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
    parse_acquire_manifest(&raw).with_context(|| format!("parsing {}", path.display()))
}

/// Load `<game_dir>/port-acquire-manifest.json` if present.
/// Returns `Ok(None)` when the file does not exist.
pub fn load_acquire_manifest_in_dir(game_dir: &Path) -> Result<Option<AcquireManifest>> {
    let p = game_dir.join(ACQUIRE_MANIFEST_FILENAME);
    if !p.is_file() {
        return Ok(None);
    }
    load_acquire_manifest(&p).map(Some)
}
