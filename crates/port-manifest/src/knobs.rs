//! Unified environment-knob registry for Apple Silicon Port Factory.
//!
//! [`KNOBS`] describes the settings accepted in `game.toml` and reported by
//! `port-runner --knobs`. Add `--json` for machine-readable output.
//! The source audit separately tracks build inputs, private process arguments
//! and test controls. Adding one of those to the audit does not expose it as a
//! game setting.
//!
//! Startup prefers a nonempty canonical environment value, then a legacy alias, then
//! `game.toml`'s `[knobs]` entry. Reported defaults leave the environment unset.
//!
//! ## Shader builds
//!
//! `PORT_SHADER_COMPILER` defaults to `native`. Explicitly select `msc` for
//! reference testing or `prefer-native` to permit MSC fallback on macOS.
//! `PORT_SHADER_BACKEND` independently selects execution. A cache-only miss
//! fails. Leave the compiler unset to let a sealed inventory supply its policy.
//! The runner reports startup inputs before bundle activation or tool discovery.
//! `port-factory` checks the package target and passes build settings to the
//! runner. `dxil-metal` checks target and selection when opening a compiler.
//!
//! ```toml
//! [knobs]
//! PORT_SHADER_COMPILER = "prefer-native"
//! PORT_SHADER_TARGET = "macos-27.0"
//! PORT_SHADER_SELECTION = "approved-recipes.txt"
//! ```
//!
//! Selection is optional. Use an absolute path if the build changes directories.
//! The compiler reads `port-shader-selection-v1` on the first line,
//! `compiler <mixed namespace before selection>` on the second, and one
//! `native <32 lowercase hex digits>` per approved portable pipeline recipe.
//! Listed recipes require native translation. Unlisted recipes use MSC.
//! Without a file, `prefer-native` tries native translation where supported.
//! A sealed player uses the resulting namespace and drops the build inputs.
//! These settings leave the CPU AOT key unchanged.
//!
//! Programmable OpenGL is a separate opt-in. Set `PORT_GL_PROGRAMMABLE = true`
//! in `[knobs]` (or `PORT_GL_PROGRAMMABLE=1` in the environment) before WGL
//! context creation. This exposes a subset of GLSL procedures on a current
//! context. The advertised OpenGL version and Direct3D policy stay unchanged.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::RwLock;

use crate::manifest::{GameManifest, UpscalerMode};

/// Value category for a registered runtime knob.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KnobType {
    Bool,
    U32,
    U64,
    I32,
    Usize,
    F64,
    String,
    Path,
    List,
    Enum(&'static [&'static str]),
}

impl KnobType {
    /// Short type label for CLI tables and JSON output.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::U32 => "u32",
            Self::U64 => "u64",
            Self::I32 => "i32",
            Self::Usize => "usize",
            Self::F64 => "f64",
            Self::String => "string",
            Self::Path => "path",
            Self::List => "list",
            Self::Enum(_) => "enum",
        }
    }

    /// Allowed values for [`Self::Enum`] knobs, if any.
    pub fn enum_values(self) -> Option<&'static [&'static str]> {
        match self {
            Self::Enum(vals) => Some(vals),
            _ => None,
        }
    }
}

/// Static declaration of one Port Factory runtime knob.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KnobSpec {
    /// Canonical environment variable name (universal `PORT_*` or cross-crate name).
    pub name: &'static str,
    /// Legacy or alternate environment variable names (e.g. `AW2_*`).
    pub aliases: &'static [&'static str],
    /// Parsed value type.
    pub kind: KnobType,
    /// Effective default value when unset (empty string means unset / auto).
    pub default: &'static str,
    /// Concise description of what the knob controls.
    pub description: &'static str,
    /// Whether changing this knob alters generated ARM64 AOT/JIT code or stubs
    /// and therefore must partition the `.aot` cache key.
    pub affects_aot_key: bool,
    /// Workspace consumers, including tools and tests that set or clear the knob.
    pub crates: &'static [&'static str],
}

/// Provenance of a knob's effective value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KnobSource {
    /// Set in process environment via canonical [`KnobSpec::name`].
    Env,
    /// Set in process environment via a legacy/alternate alias.
    EnvAlias(&'static str),
    /// Set in `game.toml`'s `[knobs]` section.
    Manifest,
    /// Neither process env nor `game.toml` set this knob; using [`KnobSpec::default`].
    Default,
}

impl KnobSource {
    /// Machine-readable source tag for JSON output.
    pub fn tag(&self) -> &'static str {
        match self {
            Self::Env => "env",
            Self::EnvAlias(_) => "env_alias",
            Self::Manifest => "game.toml",
            Self::Default => "default",
        }
    }

    /// Human-readable source label for `--knobs` table output.
    pub fn display_label(&self) -> String {
        match self {
            Self::Env => "env".to_string(),
            Self::EnvAlias(alias) => format!("env ({alias})"),
            Self::Manifest => "game.toml".to_string(),
            Self::Default => "default".to_string(),
        }
    }
}

/// Resolved effective value and provenance for a registered knob.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedKnob {
    pub spec: &'static KnobSpec,
    pub value: String,
    pub source: KnobSource,
}

/// Process-wide `[knobs]` table loaded from the active `game.toml` (if any).
static ACTIVE_MANIFEST_KNOBS: RwLock<Option<BTreeMap<String, String>>> = RwLock::new(None);

/// Look up a knob specification by canonical name or any registered alias.
pub fn lookup(name_or_alias: &str) -> Option<&'static KnobSpec> {
    let trimmed = name_or_alias.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(idx) = KNOBS.binary_search_by_key(&trimmed, |k| k.name) {
        return Some(&KNOBS[idx]);
    }
    KNOBS
        .iter()
        .find(|k| k.aliases.iter().any(|&a| a == trimmed))
}

/// Look up a knob specification case-insensitively by canonical name or alias.
pub fn lookup_ignore_ascii_case(name_or_alias: &str) -> Option<&'static KnobSpec> {
    if let Some(exact) = lookup(name_or_alias) {
        return Some(exact);
    }
    let trimmed = name_or_alias.trim();
    KNOBS.iter().find(|k| {
        k.name.eq_ignore_ascii_case(trimmed)
            || k.aliases.iter().any(|a| a.eq_ignore_ascii_case(trimmed))
    })
}

fn read_env_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn find_manifest_value(
    spec: &KnobSpec,
    manifest_knobs: &BTreeMap<String, String>,
) -> Option<String> {
    if let Some(v) = manifest_knobs.get(spec.name) {
        return Some(v.clone());
    }
    for (k, v) in manifest_knobs {
        if k.eq_ignore_ascii_case(spec.name) {
            return Some(v.clone());
        }
    }
    for &alias in spec.aliases {
        if let Some(v) = manifest_knobs.get(alias) {
            return Some(v.clone());
        }
        for (k, v) in manifest_knobs {
            if k.eq_ignore_ascii_case(alias) {
                return Some(v.clone());
            }
        }
    }
    None
}

/// Normalize boolean strings from `game.toml` into `"1"` / `"0"` so legacy env readers
/// checking `v == "1"` or `v != "0"` behave consistently.
pub fn normalize_value_for_env(kind: KnobType, raw: &str) -> String {
    let trimmed = raw.trim();
    if matches!(kind, KnobType::Bool) {
        match trimmed.to_ascii_lowercase().as_str() {
            "true" | "yes" | "on" | "1" => return "1".to_string(),
            "false" | "no" | "off" | "0" => return "0".to_string(),
            _ => {}
        }
    }
    trimmed.to_string()
}

/// Resolve a single knob with precedence `env (canonical) > env (alias) > game.toml > default`.
pub fn resolve_spec(
    spec: &'static KnobSpec,
    manifest_knobs: Option<&BTreeMap<String, String>>,
) -> ResolvedKnob {
    if let Some(v) = read_env_nonempty(spec.name) {
        return ResolvedKnob {
            spec,
            value: v,
            source: KnobSource::Env,
        };
    }
    for &alias in spec.aliases {
        if let Some(v) = read_env_nonempty(alias) {
            return ResolvedKnob {
                spec,
                value: v,
                source: KnobSource::EnvAlias(alias),
            };
        }
    }
    if let Some(mk) = manifest_knobs {
        if let Some(v) = find_manifest_value(spec, mk) {
            return ResolvedKnob {
                spec,
                value: normalize_value_for_env(spec.kind, &v),
                source: KnobSource::Manifest,
            };
        }
    }
    ResolvedKnob {
        spec,
        value: spec.default.to_string(),
        source: KnobSource::Default,
    }
}

/// Resolve every registered knob against the current process environment and optional
/// `game.toml` `[knobs]` table.
pub fn resolve_all(manifest_knobs: Option<&BTreeMap<String, String>>) -> Vec<ResolvedKnob> {
    KNOBS
        .iter()
        .map(|spec| resolve_spec(spec, manifest_knobs))
        .collect()
}

/// Return any keys in `manifest_knobs` that do not match a registered knob name or alias.
pub fn validate_manifest_knobs(manifest_knobs: &BTreeMap<String, String>) -> Vec<String> {
    manifest_knobs
        .keys()
        .filter(|k| lookup_ignore_ascii_case(k).is_none())
        .cloned()
        .collect()
}

fn env_flag_enabled(raw: &str) -> bool {
    !matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "0" | "false" | "no" | "off"
    )
}

fn manifest_has_key_ci(knobs: &BTreeMap<String, String>, names: &[&str]) -> bool {
    knobs
        .keys()
        .any(|k| names.iter().any(|n| k.eq_ignore_ascii_case(n)))
}

fn find_manifest_key_ci<'a>(
    knobs: &'a BTreeMap<String, String>,
    names: &[&str],
) -> Option<&'a str> {
    for &name in names {
        if let Some(v) = knobs.get(name) {
            return Some(v.as_str());
        }
        for (k, v) in knobs {
            if k.eq_ignore_ascii_case(name) {
                return Some(v.as_str());
            }
        }
    }
    None
}

/// Pure upscaler-mode resolver (exposed for deterministic unit testing).
///
/// Precedence:
/// `CLI --upscaler > env PORT_UPSCALER > env PORT_METALFX/PORT_METALFX_TEMPORAL (or AW2_* aliases)`
/// `> game.toml [knobs] PORT_UPSCALER > game.toml [knobs] PORT_METALFX* > game.toml [runtime] upscaler > default (temporal)`.
pub fn resolve_upscaler_mode_from_inputs(
    cli: Option<UpscalerMode>,
    env_upscaler: Option<&str>,
    env_metalfx: Option<&str>,
    env_metalfx_temporal: Option<&str>,
    manifest: Option<&GameManifest>,
) -> Result<UpscalerMode, String> {
    if let Some(mode) = cli {
        return Ok(mode);
    }
    if let Some(raw) = env_upscaler.map(str::trim).filter(|s| !s.is_empty()) {
        return UpscalerMode::parse(raw).ok_or_else(|| {
            format!("invalid PORT_UPSCALER value {raw:?} (expected temporal, spatial, or off)")
        });
    }
    let env_mfx = env_metalfx.map(str::trim).filter(|s| !s.is_empty());
    let env_tmfx = env_metalfx_temporal.map(str::trim).filter(|s| !s.is_empty());
    if env_mfx.is_some() || env_tmfx.is_some() {
        let mfx = env_mfx.is_none_or(env_flag_enabled);
        let tmfx = env_tmfx.is_none_or(env_flag_enabled);
        return Ok(UpscalerMode::from_legacy_flags(mfx, tmfx));
    }
    if let Some(m) = manifest {
        if let Some(raw) = find_manifest_key_ci(&m.knobs, &["PORT_UPSCALER"])
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return UpscalerMode::parse(raw).ok_or_else(|| {
                format!(
                    "invalid game.toml [knobs] PORT_UPSCALER value {raw:?} (expected temporal, spatial, or off)"
                )
            });
        }
        let mk_mfx = find_manifest_key_ci(&m.knobs, &["PORT_METALFX", "AW2_METALFX"])
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let mk_tmfx = find_manifest_key_ci(
            &m.knobs,
            &["PORT_METALFX_TEMPORAL", "AW2_METALFX_TEMPORAL"],
        )
        .map(str::trim)
        .filter(|s| !s.is_empty());
        if mk_mfx.is_some() || mk_tmfx.is_some() {
            let mfx = mk_mfx.is_none_or(env_flag_enabled);
            let tmfx = mk_tmfx.is_none_or(env_flag_enabled);
            return Ok(UpscalerMode::from_legacy_flags(mfx, tmfx));
        }
        if let Some(mode) = m.upscaler {
            return Ok(mode);
        }
    }
    Ok(UpscalerMode::Temporal)
}

/// Resolve the effective [`UpscalerMode`] from an optional CLI flag, current process
/// environment (`PORT_UPSCALER`, `PORT_METALFX`, `PORT_METALFX_TEMPORAL`, and `AW2_*` aliases),
/// and optional `game.toml` manifest (`[knobs]` and `[runtime] upscaler`).
pub fn resolve_upscaler_mode(
    cli: Option<UpscalerMode>,
    manifest: Option<&GameManifest>,
) -> Result<UpscalerMode, String> {
    let env_upscaler = read_env_nonempty("PORT_UPSCALER");
    let env_metalfx = read_env_nonempty("PORT_METALFX").or_else(|| read_env_nonempty("AW2_METALFX"));
    let env_metalfx_temporal = read_env_nonempty("PORT_METALFX_TEMPORAL")
        .or_else(|| read_env_nonempty("AW2_METALFX_TEMPORAL"));
    resolve_upscaler_mode_from_inputs(
        cli,
        env_upscaler.as_deref(),
        env_metalfx.as_deref(),
        env_metalfx_temporal.as_deref(),
        manifest,
    )
}

/// Merge `manifest.knobs` with structured manifest fields that map to canonical knobs
/// (`[cpu] mode`, `[cpu] max_cores`, `[runtime] upscaler`) without overriding explicit `[knobs]`.
pub fn effective_manifest_knobs(manifest: &GameManifest) -> BTreeMap<String, String> {
    let mut merged = manifest.knobs.clone();
    if let Some(mode) = manifest.cpu.mode {
        let has_mode = merged
            .keys()
            .any(|k| k.eq_ignore_ascii_case("PORT_CPU_MODE"));
        if !has_mode {
            merged.insert("PORT_CPU_MODE".to_string(), mode.to_toml_value().to_string());
        }
    }
    if let Some(max_cores) = manifest.cpu.max_cores {
        let has_max = merged
            .keys()
            .any(|k| k.eq_ignore_ascii_case("PORT_CPU_MAX_CORES"));
        if !has_max {
            merged.insert("PORT_CPU_MAX_CORES".to_string(), max_cores.to_string());
        }
    }
    if let Some(upscaler) = manifest.upscaler {
        let has_upscaler_knob = manifest_has_key_ci(
            &merged,
            &[
                "PORT_UPSCALER",
                "PORT_METALFX",
                "AW2_METALFX",
                "PORT_METALFX_TEMPORAL",
                "AW2_METALFX_TEMPORAL",
            ],
        );
        if !has_upscaler_knob {
            merged.insert(
                "PORT_UPSCALER".to_string(),
                upscaler.to_toml_value().to_string(),
            );
        }
    }
    merged
}

/// Resolve the effective [`UpscalerMode`], its winning [`KnobSource`], and whether it came
/// from the unified `PORT_UPSCALER` knob (vs legacy `PORT_METALFX` / `PORT_METALFX_TEMPORAL`).
fn resolve_upscaler_with_source(
    manifest: Option<&GameManifest>,
) -> Result<(UpscalerMode, KnobSource, bool), String> {
    if let Some(raw) = read_env_nonempty("PORT_UPSCALER") {
        let mode = UpscalerMode::parse(&raw).ok_or_else(|| {
            format!("invalid PORT_UPSCALER value {raw:?} (expected temporal, spatial, or off)")
        })?;
        return Ok((mode, KnobSource::Env, true));
    }

    let env_mfx = read_env_nonempty("PORT_METALFX")
        .map(|v| (v, KnobSource::Env))
        .or_else(|| {
            read_env_nonempty("AW2_METALFX").map(|v| (v, KnobSource::EnvAlias("AW2_METALFX")))
        });
    let env_tmfx = read_env_nonempty("PORT_METALFX_TEMPORAL")
        .map(|v| (v, KnobSource::Env))
        .or_else(|| {
            read_env_nonempty("AW2_METALFX_TEMPORAL")
                .map(|v| (v, KnobSource::EnvAlias("AW2_METALFX_TEMPORAL")))
        });
    if env_mfx.is_some() || env_tmfx.is_some() {
        let mfx = env_mfx.as_ref().is_none_or(|(v, _)| env_flag_enabled(v));
        let tmfx = env_tmfx.as_ref().is_none_or(|(v, _)| env_flag_enabled(v));
        let mode = UpscalerMode::from_legacy_flags(mfx, tmfx);
        let src = if !mfx {
            env_mfx.as_ref().map(|(_, s)| s.clone()).unwrap()
        } else if !tmfx {
            env_tmfx.as_ref().map(|(_, s)| s.clone()).unwrap()
        } else {
            env_mfx
                .as_ref()
                .or(env_tmfx.as_ref())
                .map(|(_, s)| s.clone())
                .unwrap()
        };
        return Ok((mode, src, false));
    }

    if let Some(m) = manifest {
        if let Some(raw) = find_manifest_key_ci(&m.knobs, &["PORT_UPSCALER"])
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let mode = UpscalerMode::parse(raw).ok_or_else(|| {
                format!(
                    "invalid game.toml [knobs] PORT_UPSCALER value {raw:?} (expected temporal, spatial, or off)"
                )
            })?;
            return Ok((mode, KnobSource::Manifest, true));
        }
        let mk_mfx = find_manifest_key_ci(&m.knobs, &["PORT_METALFX", "AW2_METALFX"])
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let mk_tmfx = find_manifest_key_ci(
            &m.knobs,
            &["PORT_METALFX_TEMPORAL", "AW2_METALFX_TEMPORAL"],
        )
        .map(str::trim)
        .filter(|s| !s.is_empty());
        if mk_mfx.is_some() || mk_tmfx.is_some() {
            let mfx = mk_mfx.is_none_or(env_flag_enabled);
            let tmfx = mk_tmfx.is_none_or(env_flag_enabled);
            return Ok((
                UpscalerMode::from_legacy_flags(mfx, tmfx),
                KnobSource::Manifest,
                false,
            ));
        }
        if let Some(mode) = m.upscaler {
            return Ok((mode, KnobSource::Manifest, true));
        }
    }

    Ok((UpscalerMode::Temporal, KnobSource::Default, false))
}

fn resolve_all_for_manifest_inner(
    manifest: Option<&GameManifest>,
) -> Result<(Vec<ResolvedKnob>, Option<BTreeMap<String, String>>, UpscalerMode, KnobSource, bool), String> {
    if let Some(m) = manifest {
        let unknown = validate_manifest_knobs(&m.knobs);
        if !unknown.is_empty() {
            return Err(format!(
                "unknown knob(s) in game.toml [knobs]: {} (run `port-runner --knobs` to list registered knobs)",
                unknown.join(", ")
            ));
        }
    }

    let (upscaler_mode, upscaler_source, unified_won) = resolve_upscaler_with_source(manifest)?;
    let eff_knobs = manifest.map(effective_manifest_knobs);
    let mut resolved = resolve_all(eff_knobs.as_ref());

    if upscaler_source != KnobSource::Default {
        let mfx_val = if upscaler_mode.metalfx_enabled() { "1" } else { "0" };
        let tmfx_val = if upscaler_mode.temporal_enabled() { "1" } else { "0" };
        for entry in &mut resolved {
            match entry.spec.name {
                "PORT_UPSCALER" => {
                    entry.value = upscaler_mode.as_str().to_string();
                    entry.source = upscaler_source.clone();
                }
                "PORT_METALFX" => {
                    if unified_won || entry.value != mfx_val {
                        entry.value = mfx_val.to_string();
                        entry.source = upscaler_source.clone();
                    }
                }
                "PORT_METALFX_TEMPORAL" => {
                    if unified_won || !upscaler_mode.metalfx_enabled() || entry.value != tmfx_val {
                        entry.value = tmfx_val.to_string();
                        entry.source = upscaler_source.clone();
                    }
                }
                _ => {}
            }
        }
    }

    Ok((resolved, eff_knobs, upscaler_mode, upscaler_source, unified_won))
}

/// Resolve all registered knobs against the current process environment and optional
/// `game.toml` manifest (validating `[knobs]`, merging structured `[cpu]` / `[runtime] upscaler`
/// fields, and reconciling `PORT_UPSCALER` with `PORT_METALFX` / `PORT_METALFX_TEMPORAL`).
///
/// Used by both startup (`apply_manifest_and_aliases`) and `--knobs` reporting so reported
/// effective values always match what startup applies without mutating process `std::env`.
pub fn resolve_all_for_manifest(
    manifest: Option<&GameManifest>,
) -> Result<Vec<ResolvedKnob>, String> {
    let (resolved, _, _, _, _) = resolve_all_for_manifest_inner(manifest)?;
    Ok(resolved)
}

/// Apply `[knobs]` from `manifest` (if present) and synchronize canonical `PORT_*` names
/// with their legacy `AW2_*` aliases before the runtime starts.
///
/// Precedence is strictly `env (canonical) > env (alias) > game.toml [knobs] > default`:
/// - Fails loudly with an error if `[knobs]` contains any unregistered knob name.
/// - Mirrors any env-set canonical knob to all of its aliases (and vice versa) so
///   unmigrated legacy call sites immediately honor canonical `PORT_*` overrides.
/// - Materializes non-overridden `game.toml` `[knobs]` entries into both the canonical
///   env var and all of its aliases.
/// - Leaves unset default knobs untouched in process `std::env`.
pub fn apply_manifest_and_aliases(
    manifest: Option<&GameManifest>,
) -> Result<Vec<ResolvedKnob>, String> {
    let (resolved, eff_knobs, upscaler_mode, upscaler_source, unified_won) =
        resolve_all_for_manifest_inner(manifest)?;

    if let Ok(mut guard) = ACTIVE_MANIFEST_KNOBS.write() {
        *guard = eff_knobs;
    }

    for entry in &resolved {
        // When only legacy `PORT_METALFX*` selected the mode, avoid synthesizing an unrelated
        // `PORT_UPSCALER` env var (downstream MetalFX readers already honor `PORT_METALFX*`).
        if entry.spec.name == "PORT_UPSCALER" && !unified_won {
            continue;
        }
        match entry.source {
            KnobSource::Env => {
                std::env::set_var(entry.spec.name, &entry.value);
                for &alias in entry.spec.aliases {
                    std::env::set_var(alias, &entry.value);
                }
            }
            KnobSource::EnvAlias(set_alias) => {
                std::env::set_var(entry.spec.name, &entry.value);
                for &alias in entry.spec.aliases {
                    if alias != set_alias {
                        std::env::set_var(alias, &entry.value);
                    }
                }
            }
            KnobSource::Manifest => {
                std::env::set_var(entry.spec.name, &entry.value);
                for &alias in entry.spec.aliases {
                    std::env::set_var(alias, &entry.value);
                }
            }
            KnobSource::Default => {}
        }
    }

    if unified_won && upscaler_source != KnobSource::Default {
        let mfx = if upscaler_mode.metalfx_enabled() { "1" } else { "0" };
        let tmfx = if upscaler_mode.temporal_enabled() { "1" } else { "0" };
        std::env::set_var("PORT_UPSCALER", upscaler_mode.as_str());
        std::env::set_var("PORT_METALFX", mfx);
        std::env::set_var("AW2_METALFX", mfx);
        std::env::set_var("PORT_METALFX_TEMPORAL", tmfx);
        std::env::set_var("AW2_METALFX_TEMPORAL", tmfx);
    }

    Ok(resolved)
}

/// Read the effective string value of a registered knob (checking env, aliases, active
/// manifest `[knobs]`, and default). Panics in debug builds if `name` is unregistered.
pub fn get_str(name: &str) -> String {
    let Some(spec) = lookup(name) else {
        debug_assert!(false, "unregistered knob requested: {name}");
        return std::env::var(name).unwrap_or_default();
    };
    let guard = ACTIVE_MANIFEST_KNOBS.read().ok();
    let mk = guard.as_ref().and_then(|g| g.as_ref());
    resolve_spec(spec, mk).value
}

/// Read a registered boolean knob (`"1"`, `"true"`, `"yes"`, `"on"` => `true`; `"0"`,
/// `"false"`, `"no"`, `"off"` => `false`).
pub fn get_bool(name: &str) -> bool {
    let v = get_str(name);
    let t = v.trim();
    if t.is_empty() {
        return false;
    }
    !matches!(t.to_ascii_lowercase().as_str(), "0" | "false" | "no" | "off")
}

/// Read a registered `u32` knob, falling back to its parsed default or `0`.
pub fn get_u32(name: &str) -> u32 {
    let v = get_str(name);
    if let Ok(n) = v.trim().parse::<u32>() {
        return n;
    }
    lookup(name)
        .and_then(|s| s.default.trim().parse::<u32>().ok())
        .unwrap_or(0)
}

/// Read a registered `u64` knob, falling back to its parsed default or `0`.
pub fn get_u64(name: &str) -> u64 {
    let v = get_str(name);
    if let Ok(n) = v.trim().parse::<u64>() {
        return n;
    }
    lookup(name)
        .and_then(|s| s.default.trim().parse::<u64>().ok())
        .unwrap_or(0)
}

/// Compute a deterministic 64-bit FNV-1a hash over the effective values of every
/// registered knob with `affects_aot_key == true`, using `manifest_knobs` as the
/// fallback layer beneath process env.
pub fn aot_key_hash_with(manifest_knobs: Option<&BTreeMap<String, String>>) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
    let mut h = FNV_OFFSET;
    let mut mix = |bytes: &[u8]| {
        for &b in bytes {
            h ^= b as u64;
            h = h.wrapping_mul(FNV_PRIME);
        }
        h ^= 0xff;
        h = h.wrapping_mul(FNV_PRIME);
    };
    for spec in KNOBS {
        if !spec.affects_aot_key {
            continue;
        }
        let resolved = resolve_spec(spec, manifest_knobs);
        let norm = normalize_value_for_env(spec.kind, &resolved.value);
        mix(spec.name.as_bytes());
        mix(norm.as_bytes());
    }
    h
}

/// Compute the deterministic 64-bit hash over all AOT-key-affecting knobs using the
/// active process environment and any applied `game.toml` `[knobs]`.
pub fn aot_key_hash() -> u64 {
    let guard = ACTIVE_MANIFEST_KNOBS.read().ok();
    let mk = guard.as_ref().and_then(|g| g.as_ref());
    aot_key_hash_with(mk)
}

/// Returns `true` when a knob name holds a credential/secret whose value must
/// never be printed verbatim in `--knobs` / `--knobs --json` diagnostics.
pub fn is_sensitive_knob_name(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    upper.contains("API_KEY")
        || upper.contains("SECRET")
        || upper.contains("PASSWORD")
        || upper.contains("TOKEN")
}

/// Format resolved knobs as a human-readable aligned table for `port-runner --knobs`.
pub fn format_table(resolved: &[ResolvedKnob], manifest_path: Option<&Path>) -> String {
    let mut out = String::new();
    let env_count = resolved
        .iter()
        .filter(|r| matches!(r.source, KnobSource::Env | KnobSource::EnvAlias(_)))
        .count();
    let manifest_count = resolved
        .iter()
        .filter(|r| matches!(r.source, KnobSource::Manifest))
        .count();
    let aot_count = resolved.iter().filter(|r| r.spec.affects_aot_key).count();
    out.push_str(&format!(
        "Port Factory Knob Registry ({} knobs; {} from env, {} from game.toml, {} affect AOT key)\n",
        resolved.len(),
        env_count,
        manifest_count,
        aot_count
    ));
    if let Some(p) = manifest_path {
        out.push_str(&format!("Manifest: {}\n", p.display()));
    } else {
        out.push_str("Manifest: (none)\n");
    }
    out.push_str(&format!(
        "{:<34} {:<6} {:<18} {:<24} {:<3} {:<24} {}\n",
        "NAME", "TYPE", "VALUE", "SOURCE", "AOT", "CRATES", "DESCRIPTION"
    ));
    out.push_str(&"-".repeat(132));
    out.push('\n');
    for r in resolved {
        let val_disp = if r.value.is_empty() {
            "<unset>".to_string()
        } else if is_sensitive_knob_name(r.spec.name) {
            "<redacted>".to_string()
        } else {
            r.value.clone()
        };
        let src_disp = r.source.display_label();
        let aot_disp = if r.spec.affects_aot_key { "yes" } else { "-" };
        let crates_disp = r.spec.crates.join(",");
        let desc = if r.spec.aliases.is_empty() {
            r.spec.description.to_string()
        } else {
            format!("{} [aliases: {}]", r.spec.description, r.spec.aliases.join(", "))
        };
        out.push_str(&format!(
            "{:<34} {:<6} {:<18} {:<24} {:<3} {:<24} {}\n",
            r.spec.name,
            r.spec.kind.as_str(),
            val_disp,
            src_disp,
            aot_disp,
            crates_disp,
            desc
        ));
    }
    out
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Format resolved knobs as strict JSON for `port-runner --knobs --json`.
pub fn format_json(
    resolved: &[ResolvedKnob],
    manifest_path: Option<&Path>,
    aot_hash: u64,
) -> String {
    let mut out = String::with_capacity(resolved.len() * 256);
    out.push_str("{\n");
    match manifest_path {
        Some(p) => out.push_str(&format!(
            "  \"manifest\": {},\n",
            json_escape(&p.display().to_string())
        )),
        None => out.push_str("  \"manifest\": null,\n"),
    }
    out.push_str(&format!("  \"aot_key_hash\": \"0x{aot_hash:016x}\",\n"));
    out.push_str(&format!("  \"count\": {},\n", resolved.len()));
    out.push_str("  \"knobs\": [\n");
    for (idx, r) in resolved.iter().enumerate() {
        out.push_str("    {\n");
        out.push_str(&format!("      \"name\": {},\n", json_escape(r.spec.name)));
        out.push_str("      \"aliases\": [");
        for (ai, a) in r.spec.aliases.iter().enumerate() {
            if ai > 0 {
                out.push_str(", ");
            }
            out.push_str(&json_escape(a));
        }
        out.push_str("],\n");
        out.push_str(&format!(
            "      \"type\": {},\n",
            json_escape(r.spec.kind.as_str())
        ));
        out.push_str(&format!(
            "      \"default\": {},\n",
            json_escape(r.spec.default)
        ));
        let json_val = if !r.value.is_empty() && is_sensitive_knob_name(r.spec.name) {
            "<redacted>"
        } else {
            r.value.as_str()
        };
        out.push_str(&format!("      \"value\": {},\n", json_escape(json_val)));
        out.push_str(&format!(
            "      \"source\": {},\n",
            json_escape(r.source.tag())
        ));
        match (&r.source, manifest_path) {
            (KnobSource::EnvAlias(alias), _) => {
                out.push_str(&format!("      \"source_detail\": {},\n", json_escape(alias)));
            }
            (KnobSource::Manifest, Some(p)) => {
                out.push_str(&format!(
                    "      \"source_detail\": {},\n",
                    json_escape(&p.display().to_string())
                ));
            }
            _ => {
                out.push_str("      \"source_detail\": null,\n");
            }
        }
        out.push_str(&format!(
            "      \"affects_aot_key\": {},\n",
            r.spec.affects_aot_key
        ));
        out.push_str("      \"crates\": [");
        for (ci, c) in r.spec.crates.iter().enumerate() {
            if ci > 0 {
                out.push_str(", ");
            }
            out.push_str(&json_escape(c));
        }
        out.push_str("],\n");
        out.push_str(&format!(
            "      \"description\": {}\n",
            json_escape(r.spec.description)
        ));
        if idx + 1 < resolved.len() {
            out.push_str("    },\n");
        } else {
            out.push_str("    }\n");
        }
    }
    out.push_str("  ]\n");
    out.push_str("}\n");
    out
}

/// Sorted registry of settings accepted in a game manifest.
pub const KNOBS: &[KnobSpec] = &[
    KnobSpec {
        name: "DXC_BIN",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Override path to dxc CLI binary for runtime HLSL compilation.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "DXC_DYLIB",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Override path to libdxcompiler.dylib for runtime HLSL compilation.",
        affects_aot_key: false,
        crates: &["port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "METAL_IRCONVERTER_DYLIB",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Override path to Apple Metal Shader Converter (libmetalirconverter.dylib).",
        affects_aot_key: false,
        crates: &["d3d12-metal", "d3d12-replay", "dxil-metal", "port-factory", "port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_A64_ENCODINGS",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Path to Arm A64 XML/JSON encoding catalog for offline emitter validation test.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_A64_MATCHES_OUT",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Output path for matched A64 encoding report in emitter validation test.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_ACQUIRE_DEST",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Default base download directory for tools/port-acquire game downloads.",
        affects_aot_key: false,
        crates: &["port-factory"],
    },
    KnobSpec {
        name: "PORT_ACQUIRE_STORE",
        aliases: &[],
        kind: KnobType::String,
        default: "epic",
        description: "Default store backend selected by tools/port-acquire (e.g. epic, steam).",
        affects_aot_key: false,
        crates: &["port-factory"],
    },
    KnobSpec {
        name: "PORT_ACTIVATE",
        aliases: &["AW2_ACTIVATE"],
        kind: KnobType::Bool,
        default: "0",
        description: "Force macOS application foreground activation on window creation.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AIR_NO_RES_HEAP",
        aliases: &["AW2_AIR_NO_RES_HEAP"],
        kind: KnobType::Bool,
        default: "0",
        description: "Bypass SFI0 RESOURCE_HEAP_INDEXING opacity when metallib RBUF proves heap unused.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_AIR_TBUF_SPEC",
        aliases: &[],
        kind: KnobType::Bool,
        default: "1",
        description: "Specialize air_tbuf software typed-buffer fallback helpers via Metal function constants for non-volatile descriptor ranges based on active view formats (0 disables).",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_AK_FORCE_SSE",
        aliases: &["AW2_AK_FORCE_SSE"],
        kind: KnobType::Bool,
        default: "0",
        description: "Force SSE mixer SIMD path in Wwise audio harness.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AK_RECORD",
        aliases: &["AW2_AK_RECORD"],
        kind: KnobType::Path,
        default: "",
        description: "Output trace path to record live Wwise AK:: API calls.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AK_REPLAY_OUT",
        aliases: &["AW2_AK_REPLAY_OUT"],
        kind: KnobType::Path,
        default: "",
        description: "Output WAV path for Wwise AK:: trace replay.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AK_REPLAY_TAIL_FRAMES",
        aliases: &["AW2_AK_REPLAY_TAIL_FRAMES"],
        kind: KnobType::U64,
        default: "94",
        description: "Extra tail frames rendered at end of Wwise trace replay.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AK_REPLAY_TAP",
        aliases: &["AW2_AK_REPLAY_TAP"],
        kind: KnobType::Path,
        default: "",
        description: "Optional tap output path during Wwise trace replay.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AK_SEED",
        aliases: &["AW2_AK_SEED"],
        kind: KnobType::String,
        default: "0x5eed",
        description: "RNG seed (decimal or hex) used by Wwise audio oracle harness.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AK_TRACE",
        aliases: &["AW2_AK_TRACE"],
        kind: KnobType::Path,
        default: "",
        description: "Input trace path for Wwise AK:: offline replay.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AOT",
        aliases: &["AW2_DLL_AOT"],
        kind: KnobType::U32,
        default: "2",
        description: "AOT translation cache mode: 0=JIT only, 1=load caches, 2=load + background build.",
        affects_aot_key: false,
        crates: &["port-factory", "port-loader", "win32-rt", "x86-runtime"],
    },
    KnobSpec {
        name: "PORT_AOT_ALLOW",
        aliases: &[],
        kind: KnobType::List,
        default: "",
        description: "Comma-separated guest VA ranges allowed to load from AOT caches.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_AOT_BG_DELAY",
        aliases: &["AW2_DLL_AOT_BG_DELAY"],
        kind: KnobType::U32,
        default: "60",
        description: "Seconds after first AOT activation before background rebuilds and sweeps run.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_AOT_BUILD",
        aliases: &["AW2_DLL_AOT_BUILD"],
        kind: KnobType::String,
        default: "",
        description: "Build .aot caches for listed module substrings (1/all for all mapped modules).",
        affects_aot_key: false,
        crates: &["port-loader", "x86-runtime"],
    },
    KnobSpec {
        name: "PORT_AOT_CLOSURE",
        aliases: &["AW2_DLL_AOT_CLOSURE"],
        kind: KnobType::U32,
        default: "128",
        description: "Static CFG closure BFS depth per discovered root during AOT prewarming.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_AOT_DIR",
        aliases: &["AW2_DLL_AOT_DIR"],
        kind: KnobType::Path,
        default: "",
        description: "Writable directory for relocatable ARM64 .aot block caches.",
        affects_aot_key: false,
        crates: &["port-factory", "port-loader", "port-manifest", "win32-rt", "x86-runtime"],
    },
    KnobSpec {
        name: "PORT_AOT_DYLIB",
        aliases: &["AW2_AOT_DYLIB"],
        kind: KnobType::Path,
        default: "",
        description: "Comma-separated paths to precompiled native AOT dylibs to load.",
        affects_aot_key: false,
        crates: &["port-factory", "port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_AOT_FALLBACK_DIR",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Read-only fallback directory for bundled .aot caches (never written).",
        affects_aot_key: false,
        crates: &["port-factory", "port-loader", "port-manifest", "win32-rt", "x86-runtime"],
    },
    KnobSpec {
        name: "PORT_AOT_GUARD",
        aliases: &["AW2_DLL_AOT_GUARD"],
        kind: KnobType::Bool,
        default: "1",
        description: "Enable AOT crash-loop guard (disables AOT for one run after rapid crash).",
        affects_aot_key: false,
        crates: &["port-factory", "port-loader", "x86-runtime"],
    },
    KnobSpec {
        name: "PORT_AOT_GUARD_SECS",
        aliases: &["AW2_DLL_AOT_GUARD_SECS"],
        kind: KnobType::U32,
        default: "120",
        description: "Session duration threshold (seconds) for the AOT crash-loop guard.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_AOT_JUMPTABLES",
        aliases: &["AW2_DLL_AOT_JUMPTABLES"],
        kind: KnobType::Bool,
        default: "1",
        description: "Enable RIP-relative switch/jump-table discovery during AOT CFG closure.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_AOT_NO_COND_PATCH",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Disable direct conditional-branch patching between installed AOT blocks.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_AOT_NO_LINK",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Disable direct branch linking between installed AOT blocks.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_AOT_OPT",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Optimize register runs and bounded direct-jump regions during AOT translation.",
        affects_aot_key: true,
        crates: &["port-loader", "x86-runtime"],
    },
    KnobSpec {
        name: "PORT_AOT_PCMAP",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Emit separate opt-in .pcmap sidecar files mapping native AOT PC spans to guest instruction RVAs.",
        affects_aot_key: false,
        crates: &["x86-runtime", "port-loader"],
    },
    KnobSpec {
        name: "PORT_AOT_PDATA",
        aliases: &["AW2_DLL_AOT_PDATA"],
        kind: KnobType::Bool,
        default: "1",
        description: "Use PE .pdata RUNTIME_FUNCTION table for AOT root discovery.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_AOT_PROBE",
        aliases: &["AW2_DLL_AOT_PROBE"],
        kind: KnobType::Bool,
        default: "1",
        description: "Emit shared AOT probe-table lookup inside JIT lookup stubs.",
        affects_aot_key: true,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_AOT_RELOC_ROOTS",
        aliases: &[],
        kind: KnobType::Bool,
        default: "1",
        description: "Harvest code roots from PE base relocations during AOT prewarming.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_AOT_REPLAY_REPORT",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Report replayed callback RVAs with emitted ARM64 entries during offline AOT prewarm.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_AOT_REVIVE",
        aliases: &["AW2_DLL_AOT_REVIVE"],
        kind: KnobType::Bool,
        default: "1",
        description: "Allow revalidated AOT blocks to be revived after code-page reprotection.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_AOT_SKIP",
        aliases: &[],
        kind: KnobType::List,
        default: "",
        description: "Comma-separated guest VA ranges excluded from AOT cache installation.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_AOT_STRICT",
        aliases: &[],
        kind: KnobType::Enum(&["off", "report", "fail"]),
        default: "off",
        description: "Strict AOT fallback accounting: 'report' logs & counts runtime JIT compiles, interpreter steps, and software-FP fallbacks with module+RVA; 'fail' aborts (exit 87) on the first fallback.",
        affects_aot_key: false,
        crates: &["port-factory", "x86-runtime"],
    },
    KnobSpec {
        name: "PORT_AOT_THREADS",
        aliases: &["AW2_DLL_AOT_THREADS"],
        kind: KnobType::U32,
        default: "0",
        description: "Worker thread count for AOT prewarming/builds (0 = available parallelism).",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_AOT_VERIFY",
        aliases: &["AW2_DLL_AOT_VERIFY"],
        kind: KnobType::U32,
        default: "0",
        description: "Re-translate and verify every loaded AOT block against the live JIT.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_ASLR_RETRY",
        aliases: &["AW2_ASLR_RETRY"],
        kind: KnobType::U32,
        default: "0",
        description: "Internal counter tracking ASLR preferred-base re-exec attempts.",
        affects_aot_key: false,
        crates: &["port-loader"],
    },
    KnobSpec {
        name: "PORT_ASYNC_COMMIT",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Opt-in offload of Direct-queue MTL4CommandQueue commits and fused events to an in-order worker thread.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "d3d12-replay", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_ASYNC_ML_COMMIT",
        aliases: &[],
        kind: KnobType::Bool,
        default: "1",
        description: "Offload Direct-queue MTL4CommandQueue commits containing MetalFX/ML work to the lazy in-order commit worker while keeping non-ML commits inline.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_AUDIO",
        aliases: &["AW2_AUDIO"],
        kind: KnobType::String,
        default: "",
        description: "Audio routing mode ('native' routes hooked Wwise exports to wwise-audio).",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AUDIO_BACKEND",
        aliases: &["AW2_AUDIO_BACKEND"],
        kind: KnobType::String,
        default: "coreaudio",
        description: "Audio output backend (coreaudio, null, etc.).",
        affects_aot_key: false,
        crates: &["port-factory", "port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_AUDIO_CHANNELS",
        aliases: &["AW2_AUDIO_CHANNELS"],
        kind: KnobType::U32,
        default: "0",
        description: "Override reported WASAPI mix format channel count (0 = device default).",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AUDIO_DEVICE",
        aliases: &["AW2_AUDIO_DEVICE"],
        kind: KnobType::String,
        default: "",
        description: "Substring match to select a specific CoreAudio output device.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AUDIO_DEVICE_EVENTS",
        aliases: &["AW2_AUDIO_DEVICE_EVENTS"],
        kind: KnobType::Bool,
        default: "1",
        description: "Watch CoreAudio device hotplug and default-device change events.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AUDIO_HARNESS",
        aliases: &["AW2_AUDIO_HARNESS"],
        kind: KnobType::Bool,
        default: "0",
        description: "Run the standalone Wwise audio test harness instead of the game.",
        affects_aot_key: false,
        crates: &["port-loader"],
    },
    KnobSpec {
        name: "PORT_AUDIO_HARNESS_BANK",
        aliases: &["AW2_AUDIO_HARNESS_BANK"],
        kind: KnobType::String,
        default: "play_gui_caseboard_hand_up",
        description: "Default Wwise soundbank name loaded by audio harness.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AUDIO_HARNESS_BANKS",
        aliases: &["AW2_AUDIO_HARNESS_BANKS"],
        kind: KnobType::List,
        default: "",
        description: "Comma-separated list of Wwise banks loaded by audio oracle harness.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AUDIO_HARNESS_BYPASS_FX",
        aliases: &["AW2_AUDIO_HARNESS_BYPASS_FX"],
        kind: KnobType::Bool,
        default: "0",
        description: "Bypass Wwise effect plugins during oracle harness rendering.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AUDIO_HARNESS_DIR",
        aliases: &["AW2_AUDIO_HARNESS_DIR"],
        kind: KnobType::Path,
        default: "",
        description: "Base directory for audio harness input/output artifacts.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AUDIO_HARNESS_DRAIN_FRAMES",
        aliases: &["AW2_AUDIO_HARNESS_DRAIN_FRAMES"],
        kind: KnobType::U64,
        default: "938",
        description: "Maximum drain frames between oracle harness events.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AUDIO_HARNESS_EVENT",
        aliases: &["AW2_AUDIO_HARNESS_EVENT"],
        kind: KnobType::String,
        default: "",
        description: "Wwise event name posted by the audio harness.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AUDIO_HARNESS_EVENT_ID",
        aliases: &["AW2_AUDIO_HARNESS_EVENT_ID"],
        kind: KnobType::String,
        default: "",
        description: "Decimal or 0x-hex Wwise event ShortID posted by audio harness.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AUDIO_HARNESS_EVENT_IDS",
        aliases: &["AW2_AUDIO_HARNESS_EVENT_IDS"],
        kind: KnobType::String,
        default: "",
        description: "Comma/space-separated Wwise event IDs (or @file) for oracle batch capture.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AUDIO_HARNESS_MAX_FRAMES",
        aliases: &["AW2_AUDIO_HARNESS_MAX_FRAMES"],
        kind: KnobType::U64,
        default: "2813",
        description: "Maximum audio frames rendered per event in oracle harness.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AUDIO_HARNESS_MODE",
        aliases: &["AW2_AUDIO_HARNESS_MODE"],
        kind: KnobType::String,
        default: "realtime",
        description: "Audio harness execution mode (realtime, oracle, replay, etc.).",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AUDIO_HARNESS_OUT",
        aliases: &["AW2_AUDIO_HARNESS_OUT"],
        kind: KnobType::Path,
        default: "",
        description: "Output directory for audio oracle per-event WAV captures.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AUDIO_HARNESS_RELOAD",
        aliases: &["AW2_AUDIO_HARNESS_RELOAD"],
        kind: KnobType::Bool,
        default: "1",
        description: "Reload Wwise banks between events in oracle harness.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AUDIO_HARNESS_REPEAT_MS",
        aliases: &["AW2_AUDIO_HARNESS_REPEAT_MS"],
        kind: KnobType::U64,
        default: "700",
        description: "Repeat interval in milliseconds in realtime audio harness.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AUDIO_HARNESS_SECONDS",
        aliases: &["AW2_AUDIO_HARNESS_SECONDS"],
        kind: KnobType::F64,
        default: "4",
        description: "Duration in seconds for realtime audio harness playback.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AUDIO_HARNESS_STOP_AFTER",
        aliases: &["AW2_AUDIO_HARNESS_STOP_AFTER"],
        kind: KnobType::U64,
        default: "",
        description: "Frame index at which to issue StopPlayingID in oracle harness.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AUDIO_HARNESS_STOP_CURVE",
        aliases: &["AW2_AUDIO_HARNESS_STOP_CURVE"],
        kind: KnobType::I32,
        default: "4",
        description: "Wwise AkCurveInterpolation ID for StopPlayingID in oracle harness.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AUDIO_HARNESS_STOP_MS",
        aliases: &["AW2_AUDIO_HARNESS_STOP_MS"],
        kind: KnobType::I32,
        default: "0",
        description: "Fade-out duration in milliseconds for StopPlayingID in oracle harness.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AUDIO_HARNESS_TAIL_FRAMES",
        aliases: &["AW2_AUDIO_HARNESS_TAIL_FRAMES"],
        kind: KnobType::U64,
        default: "0",
        description: "Extra tail frames rendered after silence in oracle harness.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AUDIO_HARNESS_TERM",
        aliases: &["AW2_AUDIO_HARNESS_TERM"],
        kind: KnobType::Bool,
        default: "1",
        description: "Call AK::SoundEngine::Term on audio harness exit.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AUDIO_HARNESS_WARMUP",
        aliases: &["AW2_AUDIO_HARNESS_WARMUP"],
        kind: KnobType::String,
        default: "first",
        description: "Warm-up render mode in audio oracle harness.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AUDIO_LOW_LATENCY",
        aliases: &["AW2_AUDIO_LOW_LATENCY"],
        kind: KnobType::Bool,
        default: "1",
        description: "Size shared-mode WASAPI render buffers to the granted CoreAudio IO slice (0 = full 4096-frame worst-case buffer).",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AUDIO_MIN_BUFFER_FRAMES",
        aliases: &["AW2_AUDIO_MIN_BUFFER_FRAMES"],
        kind: KnobType::U32,
        default: "0",
        description: "Minimum CoreAudio ring buffer floor in audio frames (0 = auto).",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AUDIO_RATE",
        aliases: &["AW2_AUDIO_RATE"],
        kind: KnobType::U32,
        default: "48000",
        description: "Override reported WASAPI mix sample rate in Hz.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AUDIO_RT",
        aliases: &["AW2_AUDIO_RT"],
        kind: KnobType::Bool,
        default: "1",
        description: "Enable Mach real-time workgroup/thread scheduling for audio threads.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AUDIO_SIMULATE_UNPLUG",
        aliases: &["AW2_AUDIO_SIMULATE_UNPLUG"],
        kind: KnobType::String,
        default: "",
        description: "Test knob: '<secs>[,<replug_secs>]' to simulate audio device unplug.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AUDIO_TAP",
        aliases: &["AW2_AUDIO_TAP"],
        kind: KnobType::Path,
        default: "",
        description: "Base path to tap mixed WASAPI, Spatial Audio, XAudio2, and Bink2 audio output to WAV files.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AUDIO_TEST_DEVICES",
        aliases: &["AW2_AUDIO_TEST_DEVICES"],
        kind: KnobType::Bool,
        default: "0",
        description: "Gate hardware CoreAudio device enumeration tests.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_AUDIO_VERBOSE",
        aliases: &["AW2_AUDIO_VERBOSE"],
        kind: KnobType::Bool,
        default: "0",
        description: "Enable verbose logging in WASAPI/CoreAudio diagnostics and wwise-audio CLI.",
        affects_aot_key: false,
        crates: &["win32-rt", "wwise-audio"],
    },
    KnobSpec {
        name: "PORT_BANKS",
        aliases: &["AW2_BANKS"],
        kind: KnobType::Path,
        default: "",
        description: "Directory containing Wwise .bnk files for wwise-audio tests.",
        affects_aot_key: false,
        crates: &["wwise-audio"],
    },
    KnobSpec {
        name: "PORT_BARRIER_MASKS",
        aliases: &["AW2_BARRIER_MASKS"],
        kind: KnobType::Bool,
        default: "1",
        description: "Track per-stage Metal 4 barrier masks on command lists.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_BARRIER_R2R_ELIDE",
        aliases: &["AW2_BARRIER_R2R_ELIDE"],
        kind: KnobType::Bool,
        default: "1",
        description: "Elide redundant read-to-read resource transition barriers.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_BARRIER_TIGHT_STAGES",
        aliases: &["AW2_BARRIER_TIGHT_STAGES"],
        kind: KnobType::Bool,
        default: "1",
        description: "Tighten Metal 4 barrier producer/consumer stage masks.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_BARRIER_TIGHT_V2",
        aliases: &["AW2_BARRIER_TIGHT_V2"],
        kind: KnobType::Bool,
        default: "0",
        description: "Experimental v2 tight stage-mask barrier narrowing.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_BARRIER_UAV0_KEEP",
        aliases: &["AW2_BARRIER_UAV0_KEEP"],
        kind: KnobType::Bool,
        default: "0",
        description: "Keep UAV-barrier-all transitions conservative across compute/graphics.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_BENCH_CHIP",
        aliases: &[],
        kind: KnobType::String,
        default: "",
        description: "Override detected Apple Silicon chip key for `port-factory bench` baseline lookup.",
        affects_aot_key: false,
        crates: &["port-factory"],
    },
    KnobSpec {
        name: "PORT_BLIT_LIST_NARROW_V2",
        aliases: &["AW2_BLIT_LIST_NARROW_V2"],
        kind: KnobType::Bool,
        default: "0",
        description: "Experimental v2 narrowing of blit-list boundary barriers.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_BUILTIN_OVERRIDES",
        aliases: &["AW2_BUILTIN_OVERRIDES"],
        kind: KnobType::String,
        default: "",
        description: "Comma-separated builtin DLL routing overrides (0 disables all builtin overrides).",
        affects_aot_key: false,
        crates: &["port-factory", "port-loader"],
    },
    KnobSpec {
        name: "PORT_BUNDLE_VERIFY_THREADS",
        aliases: &[],
        kind: KnobType::Usize,
        default: "0",
        description: "Upper bound on simultaneous bundle verification workers (0 uses available parallelism).",
        affects_aot_key: false,
        crates: &["port-factory"],
    },
    KnobSpec {
        name: "PORT_CALLVA_PROF",
        aliases: &["AW2_CALLVA_PROF"],
        kind: KnobType::Bool,
        default: "0",
        description: "Enable guest call_va profiler.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_CALLVA_PROF_SECS",
        aliases: &["AW2_CALLVA_PROF_SECS"],
        kind: KnobType::U64,
        default: "30",
        description: "Seconds between call_va profiler summaries.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_CALL_PROF",
        aliases: &["AW2_CALL_PROF"],
        kind: KnobType::Bool,
        default: "0",
        description: "Enable legacy host-call profiler.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_CHILD_CMDLINE",
        aliases: &[],
        kind: KnobType::String,
        default: "",
        description: "Internal Windows command line passed to a guest-spawned child process.",
        affects_aot_key: false,
        crates: &["port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_CHILD_CWD",
        aliases: &[],
        kind: KnobType::String,
        default: "",
        description: "Internal Windows working directory passed to a guest-spawned child process.",
        affects_aot_key: false,
        crates: &["port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_CHILD_ENV",
        aliases: &[],
        kind: KnobType::String,
        default: "",
        description: "Internal encoded Windows environment block passed to a guest-spawned child process.",
        affects_aot_key: false,
        crates: &["port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_CHILD_EXE_WIN",
        aliases: &[],
        kind: KnobType::String,
        default: "",
        description: "Internal Windows executable path passed to a guest-spawned child process.",
        affects_aot_key: false,
        crates: &["port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_CHILD_LOG_STDERR",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Echo runner log lines to stderr even in PORT_CHILD_STDIO=1 mode.",
        affects_aot_key: false,
        crates: &["port-factory", "port-loader"],
    },
    KnobSpec {
        name: "PORT_CHILD_PROCESS",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Internal marker indicating a guest-spawned child runner process (disables disk AOT).",
        affects_aot_key: false,
        crates: &["port-factory", "port-loader", "win32-rt", "x86-runtime"],
    },
    KnobSpec {
        name: "PORT_CHILD_PROTECTED_NATIVE",
        aliases: &[],
        kind: KnobType::String,
        default: "",
        description: "Internal encoded list of parent-protected native files and subtrees inherited by guest-spawned child processes.",
        affects_aot_key: false,
        crates: &["port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_CHILD_STDIO",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Internal marker keeping stdout/stderr pipes intact for guest-spawned child processes.",
        affects_aot_key: false,
        crates: &["port-factory", "port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_CLEAR_CS_EXACT_SYNC",
        aliases: &["AW2_CLEAR_CS_EXACT_SYNC"],
        kind: KnobType::Bool,
        default: "1",
        description: "Use exact sync when compute clears follow prior compute/render work.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_CLEAR_CS_TILE4",
        aliases: &["AW2_CLEAR_CS_TILE4"],
        kind: KnobType::Bool,
        default: "1",
        description: "Use 4x-tiled compute clear kernel for large render targets/UAVs.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_CLEAR_ISOLATE_COALESCE",
        aliases: &["AW2_CLEAR_ISOLATE_COALESCE"],
        kind: KnobType::Bool,
        default: "1",
        description: "Isolate standalone clear passes from unrelated Fragment obligations and coalesce multi-attachment clears.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_CLEAR_KEEP_DSV",
        aliases: &["AW2_CLEAR_KEEP_DSV"],
        kind: KnobType::Bool,
        default: "1",
        description: "Keep deferred non-compute (DSV/RTV) clears across Barrier::Uav(0).",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_CLEAR_KEEP_SMART",
        aliases: &["AW2_CLEAR_KEEP_SMART"],
        kind: KnobType::Bool,
        default: "1",
        description: "Smartly preserve open render pass when clears do not conflict.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_CLEAR_OVERLAP_EXACT",
        aliases: &["AW2_CLEAR_OVERLAP_EXACT"],
        kind: KnobType::Bool,
        default: "1",
        description: "Use exact resource tracking to overlap independent GPU clears.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_CLEAR_PASS_FOLD_V2",
        aliases: &["AW2_CLEAR_PASS_FOLD_V2"],
        kind: KnobType::Bool,
        default: "1",
        description: "Defer layered RTV/DSV clears for pass folding/coalescing and cap standalone clear Fragment barriers.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_CLEAR_PRELIST_OVERLAP",
        aliases: &["AW2_CLEAR_PRELIST_OVERLAP"],
        kind: KnobType::Bool,
        default: "1",
        description: "Widen ListStart compute barrier when pending clears exist so clears avoid a duplicate pre-list barrier.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_CLEAR_ZERO_QB_COALESCE",
        aliases: &["AW2_CLEAR_ZERO_QB_COALESCE"],
        kind: KnobType::Bool,
        default: "1",
        description: "Eliminate unrelated Fragment queue barriers on clean non-aliased standalone clear passes.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_CODESIGN_IDENTITY",
        aliases: &[],
        kind: KnobType::String,
        default: "-",
        description: "macOS codesign signing identity for packaged .app bundles (e.g. Developer ID Application; '-' = ad-hoc).",
        affects_aot_key: false,
        crates: &["port-factory"],
    },
    KnobSpec {
        name: "PORT_COMPACT_ICB",
        aliases: &[],
        kind: KnobType::Bool,
        default: "1",
        description: "Use 3 compact ICB vertex-buffer slot tiers (6/14/30) to shrink ICB memory.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_CONTROL_DIR",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Directory for live-probe IPC command/telemetry files.",
        affects_aot_key: false,
        crates: &["port-factory", "port-loader"],
    },
    KnobSpec {
        name: "PORT_COPY_QUEUE_LIGHT",
        aliases: &["AW2_COPY_QUEUE_LIGHT"],
        kind: KnobType::Bool,
        default: "1",
        description: "Use lightweight synchronization for Copy command-queue submissions.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_CORECLR_PATH",
        aliases: &["AW2_CORECLR_PATH"],
        kind: KnobType::Path,
        default: "",
        description: "Override path to host libcoreclr.dylib for .NET hosting.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_CPU_MAX_CORES",
        aliases: &[],
        kind: KnobType::U32,
        default: "0",
        description: "Upper bound on guest logical CPUs for PORT_CPU_MODE=cap or [cpu] max_cores (0 = unset).",
        affects_aot_key: false,
        crates: &["port-loader", "port-manifest", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_CPU_MODE",
        aliases: &[],
        kind: KnobType::Enum(&["all", "p_cores", "cap"]),
        default: "all",
        description: "Guest CPU topology mode: all (P+E cores), p_cores (P-cores only), or cap (clamp to PORT_CPU_MAX_CORES).",
        affects_aot_key: false,
        crates: &["port-loader", "port-manifest", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_CPU_TS_RESOLVE",
        aliases: &[],
        kind: KnobType::Bool,
        default: "1",
        description: "Resolve same-list staged TIMESTAMP queries targeting READBACK buffers on the CPU via MTL4CounterHeap::resolveCounterRange once witnessed complete on the GPU (default 1; set 0 to force GPU resolve).",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_CRASH_DIR",
        aliases: &["AW2_CRASH_DIR"],
        kind: KnobType::Path,
        default: "",
        description: "Override directory where crash reports and minidumps are written.",
        affects_aot_key: false,
        crates: &["port-factory", "port-loader", "win32-rt", "x86-runtime"],
    },
    KnobSpec {
        name: "PORT_CRASH_DISASM",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Include x86-64/ARM64 disassembly around faulting PC in crash reports.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_CRASH_DISASM_ADDRS",
        aliases: &[],
        kind: KnobType::List,
        default: "",
        description: "Extra comma-separated hex addresses to disassemble on crash.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_CS_BIND_CACHE",
        aliases: &["AW2_CS_BIND_CACHE"],
        kind: KnobType::Bool,
        default: "1",
        description: "Cache compute pipeline and argument-table bindings across dispatches.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_CS_BIND_INTRA_SAFE",
        aliases: &["AW2_CS_BIND_INTRA_SAFE"],
        kind: KnobType::Bool,
        default: "0",
        description: "Preserve conservative intra-encoder compute bind state invalidation.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_CS_FAST_BIND_EXACT",
        aliases: &["AW2_CS_FAST_BIND_EXACT"],
        kind: KnobType::Bool,
        default: "0",
        description: "Experimental exact fast-bind tracking for compute argument tables.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_CS_IMPLICIT_UAV_BARRIER",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Insert intra-encoder Dispatch->Dispatch barriers when a compute dispatch overlaps an earlier un-barriered UAV access in the same open encoder (workaround for titles missing D3D12 UAV barriers).",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_CS_INTRA_BARRIER_EXACT",
        aliases: &["AW2_CS_INTRA_BARRIER_EXACT"],
        kind: KnobType::Bool,
        default: "0",
        description: "Experimental exact intra-compute barrier placement.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_CS_INTRA_BARRIER_V2",
        aliases: &["AW2_CS_INTRA_BARRIER_V2"],
        kind: KnobType::Bool,
        default: "1",
        description: "Use exact v2 intra-compute barrier placement (narrowed WAR/UAV/handle-kind obligations).",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_CS_MID_QB_DEFER_V3",
        aliases: &["AW2_CS_MID_QB_DEFER_V3"],
        kind: KnobType::Bool,
        default: "0",
        description: "Experimental v3 mid-compute queue barrier deferral.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_CS_MID_QB_EXACT_V2",
        aliases: &["AW2_CS_MID_QB_EXACT_V2"],
        kind: KnobType::Bool,
        default: "0",
        description: "Pair MSC compute reflection exactness with stage_gen mid-compute transition deferral.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_CS_MID_QB_RES_DEFER_V5",
        aliases: &["AW2_CS_MID_QB_RES_DEFER_V5"],
        kind: KnobType::Bool,
        default: "0",
        description: "Experimental v5 per-resource mid-compute queue barrier deferral.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_CS_MID_QB_TOUCH_DEFER",
        aliases: &["AW2_CS_MID_QB_TOUCH_DEFER"],
        kind: KnobType::Bool,
        default: "0",
        description: "Defer mid-compute queue barriers until touched resource is bound.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_CS_MID_QB_UNPOISON_V4",
        aliases: &["AW2_CS_MID_QB_UNPOISON_V4"],
        kind: KnobType::Bool,
        default: "0",
        description: "Experimental v4 unpoisoning for deferred mid-compute queue barriers.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_CS_PSO_TG",
        aliases: &["AW2_CS_PSO_TG"],
        kind: KnobType::Bool,
        default: "1",
        description: "Specialize MTL4ComputePipelineDescriptor with DXIL [numthreads] hints.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "d3d12-replay"],
    },
    KnobSpec {
        name: "PORT_CS_TO_PS_OVERLAP",
        aliases: &["AW2_CS_TO_PS_OVERLAP"],
        kind: KnobType::Bool,
        default: "0",
        description: "Allow compute-to-pixel-shader overlap on disjoint resources.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_CS_TO_PS_OVERLAP_V2",
        aliases: &["AW2_CS_TO_PS_OVERLAP_V2"],
        kind: KnobType::Bool,
        default: "1",
        description: "Allow v2 compute-to-pixel-shader overlap on proven disjoint resources.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_CS_UAV_PRODUCER_EXACT",
        aliases: &["AW2_CS_UAV_PRODUCER_EXACT"],
        kind: KnobType::Bool,
        default: "1",
        description: "Track exact compute UAV producers for downstream barrier narrowing.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_CUBIN_DUMP_DIR",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Optional directory to dump translated PTX-to-MSL cubin compute shaders for offline inspection.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_CUBIN_NAX",
        aliases: &[],
        kind: KnobType::Enum(&["", "auto", "0", "1", "off", "on", "false", "true"]),
        default: "auto",
        description: "Lower PTX mma.sync.aligned.m16n8k16 FP16 operations to Metal Performance Primitives matmul2d: auto (default, enabled on Apple9+ Metal 4 GPUs — hits per-core Neural Accelerators on Apple10+ M5/A19/M6/A20 Pro+ and eliminates per-MMA simd_shuffle transposes on Apple9 M3/M4/A17/A18; simdgroup_half8x8 on Apple7-8), 1 (force MPP matmul2d), or 0 (force simdgroup_half8x8).",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_CV_REQUEUE",
        aliases: &[],
        kind: KnobType::Bool,
        default: "1",
        description: "Wait-morph infinite exclusive SleepConditionVariableSRW waiters directly onto the SRWLOCK queue on Wake*ConditionVariable (0 disables).",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_D3D11",
        aliases: &[],
        kind: KnobType::Bool,
        default: "1",
        description: "Enable universal D3D11-on-Metal 4 runtime (0 disables).",
        affects_aot_key: false,
        crates: &["port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_D3D12_DISPATCH_CAPTURE",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "New file for one relocatable direct compute dispatch and its GPU images (macOS).",
        affects_aot_key: false,
        crates: &["d3d12-metal", "d3d12-replay"],
    },
    KnobSpec {
        name: "PORT_D3D12_DISPATCH_GROUPS",
        aliases: &[],
        kind: KnobType::String,
        default: "",
        description: "Restrict direct dispatch capture to exact decimal group counts X,Y,Z before counting occurrences.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "d3d12-replay"],
    },
    KnobSpec {
        name: "PORT_D3D12_DISPATCH_INDEX",
        aliases: &[],
        kind: KnobType::U64,
        default: "0",
        description: "Zero-based matching direct dispatch to capture in recording order.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "d3d12-replay"],
    },
    KnobSpec {
        name: "PORT_D3D12_DISPATCH_RECIPE",
        aliases: &[],
        kind: KnobType::String,
        default: "",
        description: "Restrict dispatch capture to this full 32-digit hexadecimal portable compute recipe key.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "d3d12-replay"],
    },
    KnobSpec {
        name: "PORT_D3D12_DISPATCH_TEXTURE_SUBSET",
        aliases: &[],
        kind: KnobType::String,
        default: "",
        description: "Capture selected absolute texture SRV registers as decimal space:first=register,... or space:first=none. Omitted registers require checked execution.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "d3d12-replay"],
    },
    KnobSpec {
        name: "PORT_D3D12_DISPATCH_TRIGGER",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Start counting matching direct dispatches when this regular file appears (macOS).",
        affects_aot_key: false,
        crates: &["d3d12-metal", "d3d12-replay"],
    },
    KnobSpec {
        name: "PORT_D3D12_DSV_TRACE",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Log depth/stencil view origins, recorded barriers and render pass actions when diagnosing native attachment refusals. Logs include process addresses.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_D3D12_TRACE",
        aliases: &["AW2_D3D12_TRACE"],
        kind: KnobType::Path,
        default: "",
        description: "Output path to record binary D3D12 call trace for d3d12-replay.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_D3D12_TRACE_INDEXED",
        aliases: &[],
        kind: KnobType::List,
        default: "",
        description: "With PORT_D3D12_DSV_TRACE, report the active pipeline and bindings for an exact five-argument DrawIndexedInstanced tuple. Logs include process addresses.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_D3D12_TRACE_RECIPES",
        aliases: &[],
        kind: KnobType::List,
        default: "",
        description: "Trace recording, queue admission and available Metal completion feedback for comma-separated 32-digit hexadecimal portable recipe keys. Logs include process addresses.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_D3D_CS",
        aliases: &["AW2_D3D_CS"],
        kind: KnobType::Bool,
        default: "1",
        description: "Encode D3D12 command lists on dedicated worker thread (0 = inline).",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_DEPOT_DOWNLOADER",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Override path to DepotDownloader executable for Steam downloads.",
        affects_aot_key: false,
        crates: &["port-factory"],
    },
    KnobSpec {
        name: "PORT_DESC_HEAP_CACHED",
        aliases: &["AW2_DESC_HEAP_CACHED"],
        kind: KnobType::Bool,
        default: "1",
        description: "Allocate GPU descriptor heaps with CPU-cached storage mode (default on; =0 uses write-combined).",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_DESC_TABLE_CS_FAST",
        aliases: &["AW2_DESC_TABLE_CS_FAST"],
        kind: KnobType::Bool,
        default: "0",
        description: "Fast-path compute descriptor-table binding without full rescan.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_DESC_TABLE_RES_EXACT",
        aliases: &["AW2_DESC_TABLE_RES_EXACT"],
        kind: KnobType::Bool,
        default: "0",
        description: "Track exact descriptor-table referenced resources for barrier elision.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_DIAG_GPU_NAN",
        aliases: &[],
        kind: KnobType::U64,
        default: "0",
        description: "Check GPU render-target/buffer readbacks for NaNs every N frames.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_DIAG_HAZARD_AUDIT",
        aliases: &[],
        kind: KnobType::U64,
        default: "0",
        description: "Single-frame runtime D3D12-to-Metal compute barrier and resource hazard audit on present frame N (0 = off).",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_DIAG_HAZARD_AUDIT_LOG",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Optional output path for the single-frame PORT_DIAG_HAZARD_AUDIT pass trace and summary report.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_DIFF_LIMIT",
        aliases: &["AW2_DIFF_LIMIT"],
        kind: KnobType::Usize,
        default: "0",
        description: "Maximum number of functions to test during --diff-test (0 = unlimited).",
        affects_aot_key: false,
        crates: &["port-loader"],
    },
    KnobSpec {
        name: "PORT_DIFF_ONLY",
        aliases: &["AW2_DIFF_ONLY"],
        kind: KnobType::List,
        default: "",
        description: "Comma-separated function name substrings to filter --diff-test.",
        affects_aot_key: false,
        crates: &["port-loader"],
    },
    KnobSpec {
        name: "PORT_DIFF_SHARDS",
        aliases: &["AW2_DIFF_SHARDS"],
        kind: KnobType::Bool,
        default: "0",
        description: "Include lifted shard functions during --diff-test.",
        affects_aot_key: false,
        crates: &["port-loader"],
    },
    KnobSpec {
        name: "PORT_DIRECT_CALLS",
        aliases: &["AW2_DIRECT_CALLS"],
        kind: KnobType::Bool,
        default: "1",
        description: "Allow direct host-to-guest call routing optimizations.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_DISPLAY_RES",
        aliases: &[],
        kind: KnobType::String,
        default: "",
        description: "Force reported logical Win32 display resolution as WxH.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_DLL_CHKSTK",
        aliases: &["AW2_DLL_CHKSTK"],
        kind: KnobType::Bool,
        default: "1",
        description: "Intercept guest __chkstk probes in DLL route fast path.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_DLL_FWD",
        aliases: &["AW2_DLL_FWD"],
        kind: KnobType::Bool,
        default: "1",
        description: "Enable native DLL forwarder resolution.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_DLL_LIFT",
        aliases: &["AW2_DLL_LIFT"],
        kind: KnobType::String,
        default: "",
        description: "Control statically lifted guest DLL activation.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_DLL_LIFT_COV",
        aliases: &["AW2_DLL_LIFT_COV"],
        kind: KnobType::Bool,
        default: "0",
        description: "Record coverage counts for statically lifted guest DLL functions.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_DLL_LIFT_SEL",
        aliases: &["AW2_DLL_LIFT_SEL"],
        kind: KnobType::String,
        default: "",
        description: "Diagnostic per-entry selection filter for A/B bisection of lifted DLLs.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_DLL_NATIVE",
        aliases: &["AW2_DLL_NATIVE"],
        kind: KnobType::Bool,
        default: "1",
        description: "Enable native PE DLL loading and lifting hooks.",
        affects_aot_key: false,
        crates: &["port-loader"],
    },
    KnobSpec {
        name: "PORT_DLL_PIN",
        aliases: &["AW2_DLL_PIN"],
        kind: KnobType::Bool,
        default: "1",
        description: "Attempt to map guest DLLs at their registered pinned base addresses.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_DLL_ROUTE",
        aliases: &["AW2_DLL_ROUTE"],
        kind: KnobType::Bool,
        default: "1",
        description: "Enable DLL import-stub fast routing (0 runs stubs as guest code).",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_DLL_ROUTE_LOG",
        aliases: &["AW2_DLL_ROUTE_LOG"],
        kind: KnobType::Bool,
        default: "0",
        description: "Log DLL import-stub routing and dispatch decisions.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_DLL_STACK_POS",
        aliases: &["AW2_DLL_STACK_POS"],
        kind: KnobType::Bool,
        default: "1",
        description: "Optimize guest stack positioning on DLL route transitions.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_DLSS",
        aliases: &[],
        kind: KnobType::Enum(&["", "auto", "0", "1", "off", "on", "false", "true"]),
        default: "auto",
        description: "DLSS Super Resolution backend when the game enables DLSS: auto (default, auto-discovers nvngx_dlss.dll in the game directory and uses native Metal DLSS 4.5 for 310.7+ M/L or hosts the real DLL via PTX-to-MSL cubin compute across versions, falling back to MetalFX), 1 (force real DLL/model), or 0 (force MetalFX).",
        affects_aot_key: false,
        crates: &["d3d12-metal", "port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_DLSS45",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Globally enable the native Metal DLSS 4.5 (rrlite preset M/L) backend for temporal upscaling (uses PORT_DLSS45_DLL, PORT_DLSS_DLL, or an auto-discovered 310.7+ nvngx_dlss.dll; set 0 to disable even under PORT_DLSS=auto).",
        affects_aot_key: false,
        crates: &["d3d12-metal", "port-loader"],
    },
    KnobSpec {
        name: "PORT_DLSS45_DLL",
        aliases: &["PORT_DLSS45_PATH"],
        kind: KnobType::Path,
        default: "",
        description: "Path to NVIDIA's official public nvngx_dlss.dll (310.7+ / 310.9.16); rrlite preset M/L weights and constants are scanned dynamically.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "d3d12-replay", "port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_DLSS45_EXPOSURE",
        aliases: &[],
        kind: KnobType::Enum(&["", "auto", "internal", "game"]),
        default: "auto",
        description: "DLSS 4.5 HDR exposure mode: auto (default, honors 1x1 exposure texture / pre_exposure / exposure_scale when supplied, else internal auto-exposure), internal (strict NVIDIA rrlite M/L auto-exposure), or game.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_DLSS45_PRECISION",
        aliases: &[],
        kind: KnobType::Enum(&["", "auto", "fast", "half", "exact"]),
        default: "auto",
        description: "DLSS 4.5 matrix execution tier: auto (default, picks fast on Apple10+ Metal 4.1 else half on Metal 4.0+ / exact), fast (MPP FP8 E4M3), half (MPP FP16 across enc0/dec0 and all Swin layers), or exact (scalar K32 binary16 reference).",
        affects_aot_key: false,
        crates: &["d3d12-metal", "port-loader"],
    },
    KnobSpec {
        name: "PORT_DLSS45_PRESET",
        aliases: &[],
        kind: KnobType::Enum(&["", "auto", "M", "L"]),
        default: "auto",
        description: "DLSS 4.5 rrlite model preset: auto (default, honors NGX/Streamline hints 12=L / 13=M else L at >=2.75x scale and M otherwise), M (folded), or L (unfolded).",
        affects_aot_key: false,
        crates: &["d3d12-metal", "port-loader"],
    },
    KnobSpec {
        name: "PORT_DLSS45_REACTIVE",
        aliases: &[],
        kind: KnobType::Bool,
        default: "1",
        description: "Apply the game's reactive / current-color-bias mask (when supplied) to DLSS 4.5 temporal blend weights (0 = ignore, matching native NVIDIA rrlite M/L).",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_DLSSD",
        aliases: &[],
        kind: KnobType::Enum(&["", "auto", "0", "1", "off", "on", "false", "true"]),
        default: "auto",
        description: "DLSS Ray Reconstruction backend when the game enables DLSS-RR: auto (default, auto-discovers and hosts nvngx_dlssd.dll via PTX-to-MSL cubin compute, falling back to MTL4FXTemporalDenoisedScaler), 1 (force real DLL), or 0 (force MetalFX).",
        affects_aot_key: false,
        crates: &["port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_DLSSD_DLL",
        aliases: &["PORT_DLSSD_PATH"],
        kind: KnobType::Path,
        default: "",
        description: "Path to NVIDIA's nvngx_dlssd.dll for real DLSS Ray Reconstruction (implies PORT_DLSSD=1; auto-discovered from the game directory when unset).",
        affects_aot_key: false,
        crates: &["port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_DLSSG",
        aliases: &[],
        kind: KnobType::Enum(&["", "auto", "0", "1", "off", "on", "false", "true"]),
        default: "auto",
        description: "DLSS Frame Generation backend: auto (default, auto-discovers and hosts nvngx_dlssg.dll 310.x 2x-4x MFG via PTX-to-MSL cubin compute, falling back to MTL4FXFrameInterpolator), 1 (force real DLL), or 0 (force MetalFX).",
        affects_aot_key: false,
        crates: &["port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_DLSSG_DLL",
        aliases: &["PORT_DLSSG_PATH"],
        kind: KnobType::Path,
        default: "",
        description: "Path to NVIDIA's nvngx_dlssg.dll (310.x) for real DLSS Frame Generation (implies PORT_DLSSG=1; defaults to nvngx_dlssg.dll beside the game executable).",
        affects_aot_key: false,
        crates: &["d3d12-metal", "d3d12-replay", "port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_DLSSG_MULTIPLIER",
        aliases: &[],
        kind: KnobType::U32,
        default: "0",
        description: "Override DLSS-G frame-rate multiplier (0 = follow game request, 2 = 2x / 1 generated, 3 = 3x / 2 generated, 4 = 4x / 3 generated).",
        affects_aot_key: false,
        crates: &["port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_DLSSG_PACING",
        aliases: &[],
        kind: KnobType::Bool,
        default: "1",
        description: "Pace generated and real frames evenly via presentAfterMinimumDuration when DLSS-G is active (0 presents back-to-back).",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_DLSS_DLL",
        aliases: &["PORT_DLSS_PATH"],
        kind: KnobType::Path,
        default: "",
        description: "Path to NVIDIA's nvngx_dlss.dll for real DLSS Super Resolution (implies PORT_DLSS=1; auto-discovered from the game directory when unset).",
        affects_aot_key: false,
        crates: &["d3d12-metal", "port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_DPI",
        aliases: &["AW2_DPI"],
        kind: KnobType::U32,
        default: "0",
        description: "Override reported Win32 DPI (0 = host screen DPI).",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_DXILCONV",
        aliases: &["AW2_DXILCONV"],
        kind: KnobType::Path,
        default: "",
        description: "Override path to libdxilconv.dylib for FXC SM 4/5 -> DXIL conversion.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "dxil-metal", "port-factory", "port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_EH_CHILD",
        aliases: &["AW2_EH_CHILD"],
        kind: KnobType::String,
        default: "",
        description: "Internal child-test selector for SEH/FH4 unwinder subprocess tests.",
        affects_aot_key: false,
        crates: &["win32-rt", "x86-runtime"],
    },
    KnobSpec {
        name: "PORT_EI_DISPATCH_EXACT",
        aliases: &["AW2_EI_DISPATCH_EXACT"],
        kind: KnobType::Bool,
        default: "1",
        description: "Use exact resource tracking for indirect DispatchIndirect barriers.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_EI_ICB",
        aliases: &["AW2_EI_ICB"],
        kind: KnobType::Bool,
        default: "1",
        description: "Execute D3D12 ExecuteIndirect via GPU Metal Indirect Command Buffers.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "port-loader"],
    },
    KnobSpec {
        name: "PORT_EI_INPASS",
        aliases: &["AW2_EI_INPASS"],
        kind: KnobType::Bool,
        default: "1",
        description: "Expand ExecuteIndirect ICBs inside the render pass vertex stage.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_EMPTY_ENC_ELIDE",
        aliases: &["AW2_EMPTY_ENC_ELIDE"],
        kind: KnobType::Bool,
        default: "1",
        description: "Elide opening/closing empty Metal 4 command encoders.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_EMU_BADADDR",
        aliases: &["AW2_EMU_BADADDR"],
        kind: KnobType::String,
        default: "",
        description: "Set to 'ignore' to suppress fatal halt on out-of-range guest memory access.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_EMU_CODECHECK",
        aliases: &["AW2_EMU_CODECHECK"],
        kind: KnobType::Bool,
        default: "0",
        description: "Hash guest code pages on block fill to detect self-modifying code.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_EMU_FAST",
        aliases: &["AW2_EMU_FAST"],
        kind: KnobType::Bool,
        default: "1",
        description: "Enable FastOp decoded-IR interpreter tier (0 = generic iced-x86 interpreter).",
        affects_aot_key: true,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_EMU_INT3",
        aliases: &["AW2_EMU_INT3"],
        kind: KnobType::String,
        default: "",
        description: "Set to 'return' to return instead of trapping on guest INT3 instructions.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_EMU_PROF",
        aliases: &["AW2_EMU_PROF"],
        kind: KnobType::U32,
        default: "0",
        description: "Enable x86-64 interpreter/JIT execution profiler verbosity level (0 = off).",
        affects_aot_key: true,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_EMU_PROF_FROM_FRAME",
        aliases: &["AW2_EMU_PROF_FROM_FRAME"],
        kind: KnobType::U64,
        default: "0",
        description: "Frame number after which emu_prof starts recording samples.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_EMU_PROF_INTERVAL_S",
        aliases: &["AW2_EMU_PROF_INTERVAL_S"],
        kind: KnobType::U64,
        default: "10",
        description: "Interval in seconds between periodic emu-prof log dumps.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_EMU_VERIFY",
        aliases: &["AW2_EMU_VERIFY"],
        kind: KnobType::Bool,
        default: "0",
        description: "Run live differential verification comparing JIT output against interpreter.",
        affects_aot_key: false,
        crates: &["port-factory", "x86-runtime"],
    },
    KnobSpec {
        name: "PORT_ENABLE_CUPS",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Opt-in macOS CUPS printer discovery in winspool.drv (default off to avoid lpstat subprocesses in headless/test runs).",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_ENABLE_NVAPI",
        aliases: &["AW2_ENABLE_NVAPI"],
        kind: KnobType::Bool,
        default: "0",
        description: "Expose nvapi64.dll bridge instead of reporting unsupported (also enabled automatically when PORT_GPU_VENDOR=nvidia unless explicitly set to 0).",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_ENC_STATS",
        aliases: &["AW2_ENC_STATS"],
        kind: KnobType::Bool,
        default: "0",
        description: "Enable Metal 4 encoder and barrier counters logging.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_EXEC_MODE",
        aliases: &[],
        kind: KnobType::Enum(&["auto", "jit", "static-aot", "interp"]),
        default: "auto",
        description: "Executable codegen policy: auto, jit, static-aot, or interp.",
        affects_aot_key: false,
        crates: &["port-loader", "x86-runtime"],
    },
    KnobSpec {
        name: "PORT_EXE_GUEST_LOG",
        aliases: &["AW2_EXE_GUEST_LOG"],
        kind: KnobType::Bool,
        default: "0",
        description: "Warn once per distinct main-exe IP that executes in guest mode.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_EXIT_CODE_FD",
        aliases: &[],
        kind: KnobType::String,
        default: "",
        description: "Internal pipe file descriptor carrying exact 32-bit Windows exit code to parent.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_EXIT_HOLD",
        aliases: &["AW2_EXIT_HOLD"],
        kind: KnobType::U32,
        default: "0",
        description: "Seconds to hold process alive before ExitProcess completes.",
        affects_aot_key: false,
        crates: &["port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_F16_SATURATE",
        aliases: &[],
        kind: KnobType::String,
        default: "",
        description: "Override narrow-float (F16/RG11B10) overflow saturation sanitizer (1/f16/0).",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_FACTORY_PORT",
        aliases: &[],
        kind: KnobType::U32,
        default: "7860",
        description: "HTTP listen port for the local Port Factory launcher UI.",
        affects_aot_key: false,
        crates: &["port-factory"],
    },
    KnobSpec {
        name: "PORT_FACTORY_WORKSPACE",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Workspace root path passed to the Port Factory launcher UI.",
        affects_aot_key: false,
        crates: &["port-factory"],
    },
    KnobSpec {
        name: "PORT_FAIL_ON_UNIMPL_OP",
        aliases: &[],
        kind: KnobType::Bool,
        default: "",
        description: "Abort with exit code 86 on unimplemented x86-64 instructions (default on for CLI bring-up).",
        affects_aot_key: false,
        crates: &["port-loader", "x86-runtime"],
    },
    KnobSpec {
        name: "PORT_FAST_BIND_PSO",
        aliases: &["AW2_FAST_BIND_PSO"],
        kind: KnobType::Bool,
        default: "1",
        description: "Dirty-track MTL4ArgumentTable bindings and specialize internal compute PSOs.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_FAST_ENC_STATE",
        aliases: &["AW2_FAST_ENC_STATE"],
        kind: KnobType::Bool,
        default: "1",
        description: "Cache active encoder pipeline/root/descriptor state to skip redundant binds.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_FENCE_ALL",
        aliases: &["AW2_FENCE_ALL"],
        kind: KnobType::Bool,
        default: "0",
        description: "Install memory/register fences around every replacement hook.",
        affects_aot_key: false,
        crates: &["port-loader"],
    },
    KnobSpec {
        name: "PORT_FENCE_SIGNAL_COALESCE",
        aliases: &["AW2_FENCE_SIGNAL_COALESCE"],
        kind: KnobType::Bool,
        default: "1",
        description: "Coalesce mid-frame Direct queue ID3D12CommandQueue::Signal calls.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_FFMPEG_LIB_DIR",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Directory containing FFmpeg shared libraries for MediaDecoders.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_FRAME_BREAKDOWN",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Write unified per-frame CPU/JIT/bridge/GPU-pass/Present breakdown JSON (and companion .summary.txt) to this path.",
        affects_aot_key: false,
        crates: &["port-loader"],
    },
    KnobSpec {
        name: "PORT_FRAME_BREAKDOWN_PC_HZ",
        aliases: &[],
        kind: KnobType::U64,
        default: "0",
        description: "Optional CPU PC sampling frequency in Hz during PORT_FRAME_BREAKDOWN capture (0 = disabled).",
        affects_aot_key: false,
        crates: &["port-loader", "x86-runtime"],
    },
    KnobSpec {
        name: "PORT_FRAME_BREAKDOWN_RANGE",
        aliases: &[],
        kind: KnobType::String,
        default: "",
        description: "Optional frame capture window for PORT_FRAME_BREAKDOWN (e.g. '100..400' or '1500..'; default: all frames).",
        affects_aot_key: false,
        crates: &["port-loader"],
    },
    KnobSpec {
        name: "PORT_FRAME_CSV",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Write per-frame Present timing CSV (frame, elapsed_ms, dt_ms, present_ms, sync, gpu_busy_ms, captured) to this path.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_FRAME_GEN",
        aliases: &[],
        kind: KnobType::Enum(&["", "0", "off", "false", "no", "1", "1x", "on", "true", "yes", "2", "2x", "3", "3x", "4", "4x"]),
        default: "off",
        description: "Opt-in motion-assisted Frame Generation multiplier (off, 2x, 3x, 4x). Synthesizes real intermediate frames using temporal upscaler depth/motion guides; rendered and displayed FPS are always reported separately.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "win32-rt", "port-loader"],
    },
    KnobSpec {
        name: "PORT_FRAME_GEN_BACKEND",
        aliases: &[],
        kind: KnobType::Enum(&["", "auto", "compute", "gpu", "warp", "metalfx", "mfx", "apple"]),
        default: "auto",
        description: "Backend for PORT_FRAME_GEN (auto selects GPU-compute port_fg_* for 3x/4x and on macOS Apple9 compat, or MTL4FXFrameInterpolator elsewhere; metalfx caps 3x/4x to 2x).",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_FRAME_GEN_CAPTURE_TRIPLETS",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Diagnostic: when a frame capture fires on a frame with PORT_FRAME_GEN enabled, also queue sibling *_prev.png and *_fg{k}.png captures for visual inspection.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_FULLSCREEN",
        aliases: &["AW2_FULLSCREEN"],
        kind: KnobType::Bool,
        default: "0",
        description: "Start in borderless fullscreen takeover mode on macOS.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_GAMEPAD",
        aliases: &["AW2_GAMEPAD"],
        kind: KnobType::Bool,
        default: "1",
        description: "Enable Apple GameController XInput/DirectInput gamepad bridge.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_GAMES_DIR",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Parent directory of managed Steam and Epic storefront installations.",
        affects_aot_key: false,
        crates: &["port-factory"],
    },
    KnobSpec {
        name: "PORT_GAME_DIR",
        aliases: &["AW2_GAME_DIR"],
        kind: KnobType::Path,
        default: "",
        description: "Host directory containing the target Windows game executable and DLLs.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "dxil-metal", "pe-image", "port-factory", "port-loader", "win32-rt", "wwise-audio"],
    },
    KnobSpec {
        name: "PORT_GAME_LAUNCHER",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Prebuilt macOS game launcher.",
        affects_aot_key: false,
        crates: &["port-factory"],
    },
    KnobSpec {
        name: "PORT_GFX_DESC_TABLE_EXACT",
        aliases: &["AW2_GFX_DESC_TABLE_EXACT"],
        kind: KnobType::Bool,
        default: "1",
        description: "Use exact graphics descriptor-table tracking for hazard analysis.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_GFX_LAZY_ICB",
        aliases: &["AW2_GFX_LAZY_ICB"],
        kind: KnobType::Bool,
        default: "1",
        description: "Compile graphics PSOs without ICB support until ExecuteIndirect actually uses them.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_GFX_NATIVE_SPEC",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Enable lazy per-draw pf_spec_flags specialization for direct native DXIL vertex/pixel PSOs (set 1 to enable).",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_GFX_OVERLAP_CAPPED",
        aliases: &["AW2_GFX_OVERLAP_CAPPED"],
        kind: KnobType::Bool,
        default: "0",
        description: "Cap overlapping graphics passes to bound tile/memory pressure.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_GFX_OVERLAP_FRAG_CAP",
        aliases: &["AW2_GFX_OVERLAP_FRAG_CAP"],
        kind: KnobType::Bool,
        default: "0",
        description: "Cap fragment-stage overlap across consecutive graphics encoders.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_GFX_TO_PS_OVERLAP",
        aliases: &["AW2_GFX_TO_PS_OVERLAP"],
        kind: KnobType::Bool,
        default: "0",
        description: "Allow graphics-to-pixel-shader overlap on disjoint resources.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_GFX_TO_PS_OVERLAP_V2",
        aliases: &["AW2_GFX_TO_PS_OVERLAP_V2"],
        kind: KnobType::Bool,
        default: "0",
        description: "Experimental v2 graphics-to-pixel-shader overlap.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_GL_PROGRAMMABLE",
        aliases: &[],
        kind: KnobType::Enum(&["0", "1"]),
        default: "0",
        description: "Set 1 before WGL context creation to expose a subset of GLSL vertex, fragment and compute procedures on Metal. The default keeps software OpenGL 1.1.",
        affects_aot_key: false,
        crates: &["port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_GPU_CAPTURE",
        aliases: &["AW2_GPU_CAPTURE"],
        kind: KnobType::Path,
        default: "",
        description: "Output .gputrace path for programmatic Metal GPU frame capture.",
        affects_aot_key: false,
        crates: &["metal-core"],
    },
    KnobSpec {
        name: "PORT_GPU_CAPTURE_AT",
        aliases: &["AW2_GPU_CAPTURE_AT"],
        kind: KnobType::U64,
        default: "600",
        description: "Frame index at which to start programmatic Metal GPU capture.",
        affects_aot_key: false,
        crates: &["metal-core"],
    },
    KnobSpec {
        name: "PORT_GPU_CAPTURE_FRAMES",
        aliases: &["AW2_GPU_CAPTURE_FRAMES"],
        kind: KnobType::U64,
        default: "1",
        description: "Number of consecutive frames to include in Metal GPU capture.",
        affects_aot_key: false,
        crates: &["metal-core"],
    },
    KnobSpec {
        name: "PORT_GPU_VENDOR",
        aliases: &[],
        kind: KnobType::Enum(&["", "apple", "nvidia"]),
        default: "apple",
        description: "PCI GPU vendor identity reported to the guest via DXGI/DXCore/SetupAPI/registry: apple (default, 0x106B, driver 32.0.15.4000) or nvidia (0x10DE, driver 32.0.15.7216 / 572.16 matching nvapi64/slstub, for titles that gate DLSS/DLSS-RR behind an NVIDIA vendor ID).",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_HEADLESS",
        aliases: &["AW2_HEADLESS"],
        kind: KnobType::Bool,
        default: "0",
        description: "Disable AppKit windowing and run headless without GUI.",
        affects_aot_key: false,
        crates: &["port-factory", "port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_HID",
        aliases: &["AW2_HID"],
        kind: KnobType::Bool,
        default: "1",
        description: "Enable IOHIDManager DualSense/DS4 and SetupDi HID device enumeration.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_HITCH_CPU_REPORT",
        aliases: &["AW2_HITCH_CPU_REPORT"],
        kind: KnobType::Bool,
        default: "0",
        description: "Enable periodic CPU hitch profiler summary reports.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_HITCH_CPU_REPORT_S",
        aliases: &["AW2_HITCH_CPU_REPORT_S"],
        kind: KnobType::U64,
        default: "5",
        description: "Interval in seconds between periodic hitch CPU reports.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_HITCH_LOG",
        aliases: &["AW2_HITCH_LOG"],
        kind: KnobType::Path,
        default: "",
        description: "File path for frame hitch and stall diagnostic logs.",
        affects_aot_key: false,
        crates: &["port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_HITCH_MS",
        aliases: &["AW2_HITCH_MS"],
        kind: KnobType::U64,
        default: "50",
        description: "Frame duration threshold in milliseconds to log a hitch.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_HITCH_OP_MS",
        aliases: &["AW2_HITCH_OP_MS"],
        kind: KnobType::U64,
        default: "20",
        description: "Single operation threshold in milliseconds included in hitch traces.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_HLSL_COMPILER",
        aliases: &[],
        kind: KnobType::Enum(&["auto", "native"]),
        default: "auto",
        description: "Runtime HLSL compiler policy for D3DCompile*. Default auto uses the built-in pure-Rust SM 4/5 compiler with optional DXC fallback on macOS; set native to disable DXC fallback.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_HOOK_LINT",
        aliases: &["AW2_HOOK_LINT"],
        kind: KnobType::Bool,
        default: "0",
        description: "Run consistency lint checks on registered replacement hooks at load.",
        affects_aot_key: false,
        crates: &["port-loader"],
    },
    KnobSpec {
        name: "PORT_HOOK_MAX_VA",
        aliases: &["AW2_HOOK_MAX_VA"],
        kind: KnobType::String,
        default: "",
        description: "Upper guest VA bound (hex) for replacement hook bisection.",
        affects_aot_key: false,
        crates: &["port-loader"],
    },
    KnobSpec {
        name: "PORT_HOOK_MIN_VA",
        aliases: &["AW2_HOOK_MIN_VA"],
        kind: KnobType::String,
        default: "",
        description: "Lower guest VA bound (hex) for replacement hook bisection.",
        affects_aot_key: false,
        crates: &["port-loader"],
    },
    KnobSpec {
        name: "PORT_HOOK_SHARDS",
        aliases: &["AW2_HOOK_SHARDS"],
        kind: KnobType::Bool,
        default: "1",
        description: "Enable compiled-in replacement shard hooks when active.",
        affects_aot_key: false,
        crates: &["port-loader"],
    },
    KnobSpec {
        name: "PORT_HOOK_STATS",
        aliases: &["AW2_HOOK_STATS"],
        kind: KnobType::Bool,
        default: "0",
        description: "Count invocations per replacement hook.",
        affects_aot_key: false,
        crates: &["port-loader"],
    },
    KnobSpec {
        name: "PORT_HOOK_STATS_FILE",
        aliases: &["AW2_HOOK_STATS_FILE"],
        kind: KnobType::Path,
        default: "",
        description: "Output file path for periodic hook invocation statistics.",
        affects_aot_key: false,
        crates: &["port-loader"],
    },
    KnobSpec {
        name: "PORT_HOSTFXR_PATH",
        aliases: &["AW2_HOSTFXR_PATH"],
        kind: KnobType::Path,
        default: "",
        description: "Override path to host libhostfxr.dylib for .NET hosting.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_IB_BINDLESS_WAR",
        aliases: &["AW2_IB_BINDLESS_WAR"],
        kind: KnobType::Bool,
        default: "0",
        description: "Engine-specific bindless WAR intra-barrier shortcut (OFF by default).",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_IB_EXACT_OBL",
        aliases: &["AW2_IB_EXACT_OBL"],
        kind: KnobType::Bool,
        default: "1",
        description: "Use exact oblique/resource tracking for intra-encoder barriers.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_IB_SUBSTAGE_NARROW",
        aliases: &["AW2_IB_SUBSTAGE_NARROW"],
        kind: KnobType::Bool,
        default: "1",
        description: "Narrow intra-encoder barriers using sub-stage producer/consumer sets.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_IB_TIGHT",
        aliases: &["AW2_IB_TIGHT"],
        kind: KnobType::Bool,
        default: "1",
        description: "Narrow intra-pass/intra-encoder barriers based on tracked resource hazards.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_IB_UAV0_UNBOUNDED_EXACT",
        aliases: &["AW2_IB_UAV0_UNBOUNDED_EXACT"],
        kind: KnobType::Bool,
        default: "0",
        description: "Experimental exact tracking for unbounded UAV0 intra-encoder barriers.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_ICB_BATCH",
        aliases: &["AW2_ICB_BATCH"],
        kind: KnobType::Bool,
        default: "1",
        description: "Batch consecutive ExecuteIndirect draws into shared ICB runs.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_ICB_ENC_BARRIER_EXACT",
        aliases: &["AW2_ICB_ENC_BARRIER_EXACT"],
        kind: KnobType::Bool,
        default: "1",
        description: "Use exact encoder barriers around ICB execution.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_ICB_FAST_V3",
        aliases: &["AW2_ICB_FAST_V3"],
        kind: KnobType::Bool,
        default: "1",
        description: "Use fragment-aware vectorized ICB expansion with hoisted vertex barrier.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_ICB_PREPASS_COMPUTE",
        aliases: &["AW2_ICB_PREPASS_COMPUTE"],
        kind: KnobType::Bool,
        default: "0",
        description: "Expand batched ICB draws in a compute pre-pass before opening render pass (default 1 on iOS).",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_INPUT_SCRIPT",
        aliases: &["AW2_AUTO_PLAY_SCRIPT"],
        kind: KnobType::Path,
        default: "",
        description: "Comma-separated frame:action[:hold_frames] scripted keyboard/XInput events driven on swapchain Present (supports dual actions like '200:space:60', keyboard-only 'key_*', and gamepad-only 'pad_*').",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_INTERP_ARM64",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Enable the bounded ARM64 register interpreter for eligible FastOp bursts.",
        affects_aot_key: false,
        crates: &["port-loader", "x86-runtime"],
    },
    KnobSpec {
        name: "PORT_INTERP_HW_TSO",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Request hardware x86 ordering for long transfers and packed transforms on entitled Apple Silicon Macs. Requires PORT_INTERP_LOOPS.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_INTERP_LOOPS",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Run eligible interpreter loops and straight-line prefixes in bounded, statically compiled kernels.",
        affects_aot_key: false,
        crates: &["port-loader", "x86-runtime"],
    },
    KnobSpec {
        name: "PORT_INTERP_LOOP_STATS",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Report actual guest instruction counts per interpreter loop kernel at exit.",
        affects_aot_key: false,
        crates: &["port-loader", "x86-runtime"],
    },
    KnobSpec {
        name: "PORT_IOS_GPU_BUDGET_CAP_MB",
        aliases: &[],
        kind: KnobType::U64,
        default: "0",
        description: "Cap reported GPU memory budget on iOS in MiB (0 = auto).",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_IOS_ICB_PASS_CAP",
        aliases: &[],
        kind: KnobType::U32,
        default: "65536",
        description: "Maximum indirect commands per open Metal render pass on iOS before splitting.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_IOS_JETSAM_HEADROOM_MB",
        aliases: &[],
        kind: KnobType::U64,
        default: "0",
        description: "Reserved Jetsam memory headroom on iOS in MiB (0 = auto).",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_IOS_MOLTENVK",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Prebuilt iOS MoltenVK library.",
        affects_aot_key: false,
        crates: &["port-factory"],
    },
    KnobSpec {
        name: "PORT_IOS_NORMAL_QOS",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Keep elevated threads at normal QoS on iOS to reduce thermal throttling.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_IOS_PRESSURE_SYNC",
        aliases: &[],
        kind: KnobType::Bool,
        default: "1",
        description: "Enable emergency GPU drain when iOS Jetsam headroom is critical.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_IOS_PRESSURE_SYNC_MB",
        aliases: &[],
        kind: KnobType::U64,
        default: "512",
        description: "Available memory threshold (MiB) triggering iOS GPU pressure drain.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_IOS_PSO_RESET_BATCH",
        aliases: &[],
        kind: KnobType::U64,
        default: "0",
        description: "Reset MTL4Compiler scratch after N cold PSO compiles (default 12 on iOS, 0 on macOS).",
        affects_aot_key: false,
        crates: &["dxil-metal"],
    },
    KnobSpec {
        name: "PORT_IOS_STATICLIB",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Prebuilt iOS port-loader archive.",
        affects_aot_key: false,
        crates: &["port-factory"],
    },
    KnobSpec {
        name: "PORT_JIT",
        aliases: &["AW2_JIT"],
        kind: KnobType::Bool,
        default: "1",
        description: "Enable x86-64 to ARM64 block JIT translator (0 = interpreter only).",
        affects_aot_key: false,
        crates: &["port-loader", "x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_ALLOW",
        aliases: &[],
        kind: KnobType::List,
        default: "",
        description: "Comma-separated guest VA ranges allowed to run in ARM64 JIT code.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_BENCH_DLL",
        aliases: &["AW2_JIT_BENCH_DLL"],
        kind: KnobType::Path,
        default: "",
        description: "PE DLL path for the JIT benchmark suite.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_BENCH_MAX",
        aliases: &["AW2_JIT_BENCH_MAX"],
        kind: KnobType::Usize,
        default: "400",
        description: "Maximum blocks translated in the JIT benchmark.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_BENCH_OUT",
        aliases: &["AW2_JIT_BENCH_OUT"],
        kind: KnobType::Path,
        default: "/tmp/aw2_jit_bench",
        description: "Output directory for JIT benchmark artifacts.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_BENCH_RVAS",
        aliases: &["AW2_JIT_BENCH_RVAS"],
        kind: KnobType::List,
        default: "",
        description: "Comma-separated hex RVAs for JIT benchmark roots.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_BENCH_TSO",
        aliases: &["AW2_JIT_BENCH_TSO"],
        kind: KnobType::Bool,
        default: "1",
        description: "Enable TSO mode during the JIT benchmark.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_BUDGET_BACKEDGE",
        aliases: &["AW2_JIT_BUDGET_BACKEDGE"],
        kind: KnobType::Bool,
        default: "1",
        description: "Check instruction budget only at backedges, RAS rets, and lookup stubs.",
        affects_aot_key: true,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_BUDGET_LIGHT",
        aliases: &[],
        kind: KnobType::Bool,
        default: "1",
        description: "Elide instruction-budget decrements on forward-only blocks.",
        affects_aot_key: true,
        crates: &["port-loader", "x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_COV_DEPTH",
        aliases: &["AW2_JIT_COV_DEPTH"],
        kind: KnobType::U32,
        default: "128",
        description: "CFG closure depth for the JIT coverage test.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_COV_DLL",
        aliases: &["AW2_JIT_COV_DLL"],
        kind: KnobType::Path,
        default: "",
        description: "PE DLL path for the JIT coverage test.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_COV_RVAS",
        aliases: &["AW2_JIT_COV_RVAS"],
        kind: KnobType::List,
        default: "",
        description: "Comma-separated hex RVAs for the JIT coverage test.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_FAST_NAN",
        aliases: &[],
        kind: KnobType::Bool,
        default: "1",
        description: "Use native IEEE-754 ARM64 FP NaN semantics without per-op x86 QNaN tiebreak.",
        affects_aot_key: true,
        crates: &["port-loader", "x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_FLAGLAZY",
        aliases: &["AW2_JIT_FLAGLAZY"],
        kind: KnobType::Bool,
        default: "1",
        description: "Use lazy x86 flag materialization in ARM64 JIT blocks.",
        affects_aot_key: true,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_FLAGS_DEAD_AT_CALL",
        aliases: &["AW2_JIT_FLAGS_DEAD_AT_CALL"],
        kind: KnobType::U32,
        default: "3",
        description: "Bitmask of x86 flag deadness at call (bit 0) and ret (bit 1).",
        affects_aot_key: true,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_FUZZ_TRACE",
        aliases: &["AW2_JIT_FUZZ_TRACE"],
        kind: KnobType::Path,
        default: "",
        description: "Trace output path for JIT randomized fuzz tests.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_HOSTCALL",
        aliases: &["AW2_JIT_HOSTCALL"],
        kind: KnobType::Bool,
        default: "1",
        description: "Invoke host functions directly from translated code via host_xfer stub.",
        affects_aot_key: true,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_HOT",
        aliases: &["AW2_JIT_HOT"],
        kind: KnobType::U32,
        default: "2",
        description: "Block execution threshold before JIT translation triggers.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_HW_RANGE",
        aliases: &[],
        kind: KnobType::Bool,
        default: "1",
        description: "Rely on hardware MMU faults instead of software pointer range checks.",
        affects_aot_key: true,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_IC",
        aliases: &[],
        kind: KnobType::Bool,
        default: "1",
        description: "Enable per-site 2-way polymorphic inline caches for indirect call/jmp/ret.",
        affects_aot_key: true,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_LAST_BITS",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Maintain Cpu::last_bits for Win64 abi_gpr masking of DF_GAME_REPL hooks.",
        affects_aot_key: true,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_LSE2_RECORD",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Record self-patched FEAT_LSE2 unaligned block RVAs to <cache>/lse2/ for subsequent static AOT builds.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_LSE2_TRAP",
        aliases: &[],
        kind: KnobType::Bool,
        default: "1",
        description: "Rely on FEAT_LSE2 hardware + SIGBUS handler for unaligned TSO accesses.",
        affects_aot_key: true,
        crates: &["port-loader", "x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_LZ_ONLY",
        aliases: &["AW2_JIT_LZ_ONLY"],
        kind: KnobType::Usize,
        default: "",
        description: "Run only a single lazy-flag fuzz combo index.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_LZ_SEED",
        aliases: &["AW2_JIT_LZ_SEED"],
        kind: KnobType::String,
        default: "",
        description: "Hex RNG seed override for lazy-flag JIT fuzz tests.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_MEMCHK",
        aliases: &["AW2_JIT_MEMCHK"],
        kind: KnobType::U32,
        default: "15",
        description: "Bitmask enabling cheaper guest memory range and alignment checks.",
        affects_aot_key: true,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_OPT",
        aliases: &[],
        kind: KnobType::U32,
        default: "0",
        description: "ARM64 backend bitmask. 1 atomics, 2 plain calls, 4 SIMD shuffles and indexed loads/stores, 8 indirect cache addressing.",
        affects_aot_key: true,
        crates: &["port-loader", "x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_PLAINCALL",
        aliases: &["AW2_JIT_PLAINCALL"],
        kind: KnobType::Bool,
        default: "1",
        description: "Inline direct calls to DF_PLAIN builtins in translated code.",
        affects_aot_key: true,
        crates: &["port-loader", "x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_PROFILE",
        aliases: &["AW2_JIT_PROFILE"],
        kind: KnobType::Bool,
        default: "0",
        description: "Record and dump translated block execution profiles for AOT building.",
        affects_aot_key: false,
        crates: &["port-loader", "x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_PUSHPOP",
        aliases: &["AW2_JIT_PUSHPOP"],
        kind: KnobType::Bool,
        default: "1",
        description: "Emit plain pre/post-indexed push/pop and fused stp/ldp on guest stack.",
        affects_aot_key: true,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_RAS",
        aliases: &["AW2_JIT_RAS"],
        kind: KnobType::Bool,
        default: "1",
        description: "Enable shadow return-address stack (RAS) for translated guest call/ret.",
        affects_aot_key: true,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_RETLIT",
        aliases: &["AW2_JIT_RETLIT"],
        kind: KnobType::Bool,
        default: "1",
        description: "Load 64-bit code/import constants from per-block literal pools instead of movz/movk.",
        affects_aot_key: true,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_RO_PLAIN",
        aliases: &["AW2_JIT_RO_PLAIN"],
        kind: KnobType::Bool,
        default: "1",
        description: "Emit plain ldr for reads from read-only non-executable PE sections.",
        affects_aot_key: true,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_SKIP",
        aliases: &[],
        kind: KnobType::List,
        default: "",
        description: "Comma-separated guest VA ranges forced onto the interpreter.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_STACK_TSO",
        aliases: &["AW2_JIT_STACK_TSO"],
        kind: KnobType::Bool,
        default: "0",
        description: "Enforce TSO ordering on guest stack-relative [rsp+disp] accesses.",
        affects_aot_key: true,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_STATIC_GOT",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Emit adrp+ldr GOT relocations for inline plain calls so static Mach-O .aot.o objects keep __TEXT read-only.",
        affects_aot_key: true,
        crates: &["port-loader", "x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_STATIC_LSE2",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Opt into FEAT_LSE2 unaligned-trap codegen during --emit-static-o, keeping inline checks only for recorded <cache>/lse2/ blocks.",
        affects_aot_key: false,
        crates: &["port-loader"],
    },
    KnobSpec {
        name: "PORT_JIT_STATS",
        aliases: &["AW2_JIT_STATS"],
        kind: KnobType::U64,
        default: "0",
        description: "Enable JIT/AOT runtime execution counters and periodic stats reporting.",
        affects_aot_key: true,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_SX_ONLY",
        aliases: &["AW2_JIT_SX_ONLY"],
        kind: KnobType::Usize,
        default: "",
        description: "Run only a single SIMD/SSE fuzz combo index.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_SX_SEED",
        aliases: &["AW2_JIT_SX_SEED"],
        kind: KnobType::String,
        default: "",
        description: "Hex RNG seed override for SIMD/SSE JIT fuzz tests.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_THUNK_ELIDE",
        aliases: &["AW2_JIT_THUNK_ELIDE"],
        kind: KnobType::U32,
        default: "0",
        description: "Bitmask allowing guest callers to bypass registered host hook thunks.",
        affects_aot_key: true,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_TSO",
        aliases: &[],
        kind: KnobType::Bool,
        default: "1",
        description: "Enforce x86 TSO memory ordering (ldapr/stlr) on non-atomic guest loads/stores.",
        affects_aot_key: true,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_TSO_MEMCPY",
        aliases: &[],
        kind: KnobType::Bool,
        default: "1",
        description: "Enforce x86 TSO ordering on bulk string/memcpy ops (rep movs/stos/lods/scas/cmps) independently of scalar PORT_JIT_TSO.",
        affects_aot_key: true,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_TSO_VEC",
        aliases: &[],
        kind: KnobType::Bool,
        default: "1",
        description: "Enforce x86 TSO barriers on 128/256-bit vector loads/stores independently of scalar PORT_JIT_TSO.",
        affects_aot_key: true,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_VOLATILE_META",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Opt-in: use PE IMAGE_LOAD_CONFIG_DIRECTORY64.VolatileMetadataPointer to elide TSO ordering on compiler-certified non-volatile accesses (default off).",
        affects_aot_key: true,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_XMMREG",
        aliases: &["AW2_JIT_XMMREG"],
        kind: KnobType::Bool,
        default: "1",
        description: "Keep hot XMM registers live in ARM64 NEON V-registers across instructions.",
        affects_aot_key: true,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JIT_XMM_PIN",
        aliases: &[],
        kind: KnobType::Bool,
        default: "1",
        description: "Pin low XMM registers in callee-saved ARM64 V-registers across block entries.",
        affects_aot_key: true,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JOB_MARK",
        aliases: &["AW2_JOB_MARK"],
        kind: KnobType::String,
        default: "",
        description: "Optional marker tag written into job profiler logs.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JOB_PROF",
        aliases: &["AW2_JOB_PROF"],
        kind: KnobType::String,
        default: "",
        description: "Enable worker-thread job profiling output spec.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_JOB_PROF_KINDS",
        aliases: &["AW2_JOB_PROF_KINDS"],
        kind: KnobType::String,
        default: "",
        description: "Filter job profiler to specific comma-separated job kinds.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_LATENCY_CRITICAL",
        aliases: &[],
        kind: KnobType::Bool,
        default: "1",
        description: "Hold an NSProcessInfo latency-critical activity while running (0 disables).",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_LEGACY_BARRIERS",
        aliases: &["AW2_LEGACY_BARRIERS"],
        kind: KnobType::Bool,
        default: "0",
        description: "Use conservative legacy full-stage barriers instead of tracked stage masks.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_LEGENDARY",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Override path to the legendary CLI binary used by tools/port-acquire (Epic backend).",
        affects_aot_key: false,
        crates: &["port-factory"],
    },
    KnobSpec {
        name: "PORT_LEGENDARY_CONFIG",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Override LEGENDARY_CONFIG_PATH directory used by tools/port-acquire (Epic backend).",
        affects_aot_key: false,
        crates: &["port-factory"],
    },
    KnobSpec {
        name: "PORT_LIFT_TRAP_CHILD",
        aliases: &["AW2_LIFT_TRAP_CHILD"],
        kind: KnobType::String,
        default: "",
        description: "Internal child-test selector for lifted-op trap subprocess tests.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_LIST_BARRIER_TIGHT",
        aliases: &["AW2_LIST_BARRIER_TIGHT"],
        kind: KnobType::Bool,
        default: "0",
        description: "Tighten cross-list barrier stage masks at command-list boundaries.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_LIST_BOUNDARY_OVERLAP",
        aliases: &["AW2_LIST_BOUNDARY_OVERLAP"],
        kind: KnobType::Bool,
        default: "0",
        description: "Allow independent work to overlap across command-list boundaries.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_LIST_START_RENDER_SPLIT",
        aliases: &["AW2_LIST_START_RENDER_SPLIT"],
        kind: KnobType::Bool,
        default: "0",
        description: "Split render pass barriers conservatively at command-list start.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_LIST_START_SUBSTAGE",
        aliases: &["AW2_LIST_START_SUBSTAGE"],
        kind: KnobType::Bool,
        default: "1",
        description: "Use sub-stage barrier masks at command-list start.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_LOCK_CURSOR",
        aliases: &["AW2_LOCK_CURSOR"],
        kind: KnobType::Bool,
        default: "0",
        description: "Lock cursor inside the game window.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_LOCK_DISPLAY_MODE",
        aliases: &[],
        kind: KnobType::String,
        default: "",
        description: "Lock display mode policy (windowed, fullscreen, borderless, 0/off).",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_LOCK_SPIN_US",
        aliases: &["AW2_LOCK_SPIN_US"],
        kind: KnobType::U64,
        default: "2",
        description: "Maximum adaptive spin duration in microseconds for short-lived SRWLOCK and CRITICAL_SECTION acquisitions (0 disables spin).",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_LOG_APPEND",
        aliases: &["AW2_LOG_APPEND"],
        kind: KnobType::Bool,
        default: "0",
        description: "Internal flag set across re-execs to append to the existing boot log.",
        affects_aot_key: false,
        crates: &["port-loader"],
    },
    KnobSpec {
        name: "PORT_LOG_DIR",
        aliases: &["AW2_LOG_DIR"],
        kind: KnobType::Path,
        default: "",
        description: "Override directory for boot and runtime log files.",
        affects_aot_key: false,
        crates: &["port-factory", "port-loader", "win32-rt", "x86-runtime"],
    },
    KnobSpec {
        name: "PORT_LSTACK_ARENA",
        aliases: &["AW2_LSTACK_ARENA"],
        kind: KnobType::Bool,
        default: "1",
        description: "Use pooled arena allocator for lifted-function guest shadow stacks.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_LSTACK_CHECK",
        aliases: &["AW2_LSTACK_CHECK"],
        kind: KnobType::Bool,
        default: "0",
        description: "Enable guard/canary checks on lifted-function shadow stack frames.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_MANIFEST",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Path to declarative game.toml manifest.",
        affects_aot_key: false,
        crates: &["port-factory", "port-loader", "port-manifest", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_MAX_DISPLAY_WIDTH",
        aliases: &["PORT_IOS_MAX_WIDTH"],
        kind: KnobType::U32,
        default: "0",
        description: "Clamp reported display width in pixels (0 = unclamped).",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_MAX_PSO_COMPILES",
        aliases: &[],
        kind: KnobType::Usize,
        default: "0",
        description: "Cap concurrent cold MTL4Compiler PSO compilation jobs (0 = auto).",
        affects_aot_key: false,
        crates: &["dxil-metal"],
    },
    KnobSpec {
        name: "PORT_MEMDIAG",
        aliases: &["AW2_MEMDIAG"],
        kind: KnobType::Bool,
        default: "0",
        description: "Enable verbose Win32 virtual memory allocation diagnostics.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_MESH_SHADERS",
        aliases: &["AW2_MESH_SHADERS"],
        kind: KnobType::Bool,
        default: "1",
        description: "Expose D3D12_MESH_SHADER_TIER_1 support on Metal 4 (0 falls back to vertex pipelines).",
        affects_aot_key: false,
        crates: &["d3d12-metal", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_METAL41",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Master opt-in switch enabling all Metal 4.1 (macOS 27 / iOS 27 / MSL 4.1) optimizations unless individually overridden. 0 also pins run-time and offline MSL to 4.0.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "dxil-metal", "metal-core", "port-factory", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_METAL41_BLOCK_READ",
        aliases: &[],
        kind: KnobType::Bool,
        default: "1",
        description: "Use MSL 4.1 multipixel block_read<2,1> and SIMD/release-atomic variants for internal clear/present/reactive/diag kernels (on unless 0 or PORT_METAL41=0).",
        affects_aot_key: false,
        crates: &["d3d12-metal", "metal-core"],
    },
    KnobSpec {
        name: "PORT_METAL41_CONTENTION_RELIEF",
        aliases: &[],
        kind: KnobType::Enum(&["", "auto", "none"]),
        default: "",
        description: "Override Metal 4.1 MTL4ComputePipelineDescriptor.contentionRelief (auto or none).",
        affects_aot_key: false,
        crates: &["d3d12-metal", "metal-core", "vulkan-metal"],
    },
    KnobSpec {
        name: "PORT_METAL41_DIRECTML_GPU",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Offload eligible DirectML GEMM operators onto Apple Silicon GPU matrix units via MSL 4.1 tensor_inline + mpp::tensor_ops::matmul2d (defaults to PORT_METAL41).",
        affects_aot_key: false,
        crates: &["d3d12-metal", "metal-core", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_METAL41_FORWARD_PROGRESS",
        aliases: &[],
        kind: KnobType::Enum(&["", "auto", "weak", "simdgroup_parallel"]),
        default: "",
        description: "Override Metal 4.1 MTL4ComputePipelineDescriptor.forwardProgressUsage (auto, weak, or simdgroup_parallel).",
        affects_aot_key: false,
        crates: &["d3d12-metal", "metal-core", "vulkan-metal"],
    },
    KnobSpec {
        name: "PORT_METAL41_METALFX_OFFSETS",
        aliases: &[],
        kind: KnobType::Bool,
        default: "1",
        description: "Use macOS 27 MTL4FXTemporalScaler zero-copy content and output subrect offsets to avoid staging blits (on unless 0 or PORT_METAL41=0).",
        affects_aot_key: false,
        crates: &["d3d12-metal", "metal-core"],
    },
    KnobSpec {
        name: "PORT_METAL41_PERSISTENT_KERNEL",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Set Metal 4.1 MTL4ComputePipelineDescriptor.optimizeForPersistentKernel (ignored if forwardProgressUsage is weak).",
        affects_aot_key: false,
        crates: &["d3d12-metal", "metal-core", "vulkan-metal"],
    },
    KnobSpec {
        name: "PORT_METAL41_RGB32_TBUF",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Enable macOS 27 read-only MTLPixelFormatRGB32* texture-buffer SRVs on Apple10+ GPUs (defaults to PORT_METAL41), and Vulkan RGB8/RGB16/RGB32 uniform texel buffers (on unless 0).",
        affects_aot_key: false,
        crates: &["d3d12-metal", "metal-core", "vulkan-metal"],
    },
    KnobSpec {
        name: "PORT_METAL41_RTZ_FP",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Enable MSL 4.1 round-toward-zero narrowing float conversions (-fmetal-rtz-fp-conversion / MTLFloatingPointConversionRoundingModeTowardZero; defaults to PORT_METAL41).",
        affects_aot_key: false,
        crates: &["dxil-metal", "d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_METAL41_SPIRV",
        aliases: &[],
        kind: KnobType::Bool,
        default: "",
        description: "Offline MSL language: unset uses -std=metal4.1 for OS 27+ targets and metal4.0 below, 0 pins metal4.0. The legacy SPIR-V/WGSL CLI helpers use 4.1 only when this or PORT_METAL41 is set.",
        affects_aot_key: false,
        crates: &["dxil-metal"],
    },
    KnobSpec {
        name: "PORT_METAL41_VIEW_MIN_LOD",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Use macOS 27 MTLTextureViewDescriptor.minLOD on Apple10+ for D3D12 ResourceMinLODClamp and D3D11 SetResourceMinLOD (defaults to PORT_METAL41), and VK_EXT_image_view_min_lod (on unless 0).",
        affects_aot_key: false,
        crates: &["d3d12-metal", "metal-core", "vulkan-metal", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_METALFX",
        aliases: &["AW2_METALFX"],
        kind: KnobType::Bool,
        default: "1",
        description: "Enable Metal 4 MetalFX spatial upscaling (0 falls back to bilinear).",
        affects_aot_key: false,
        crates: &["d3d12-metal", "port-loader"],
    },
    KnobSpec {
        name: "PORT_METALFX_TEMPORAL",
        aliases: &["AW2_METALFX_TEMPORAL"],
        kind: KnobType::Bool,
        default: "1",
        description: "Enable Metal 4 MetalFX temporal upscaling.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "port-loader"],
    },
    KnobSpec {
        name: "PORT_METAL_PIPELINE_EXPORT",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Build-only directory for Metal 4 pipeline descriptors and their input libraries.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "dxil-metal", "port-factory"],
    },
    KnobSpec {
        name: "PORT_METAL_UTILITY_DIR",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Local macOS utility library cache. Populate with --prewarm-shaders and require a matching entry during loose playback.",
        affects_aot_key: false,
        crates: &["port-loader"],
    },
    KnobSpec {
        name: "PORT_METAL_UTILITY_EXPORT",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Build-only directory for the portable runtime utility Metal library.",
        affects_aot_key: false,
        crates: &["dxil-metal", "port-factory", "port-loader"],
    },
    KnobSpec {
        name: "PORT_MID_QB_STAGESYNC",
        aliases: &["AW2_MID_QB_STAGESYNC"],
        kind: KnobType::Bool,
        default: "1",
        description: "Defer mid-queue-barrier stage sync until dependent consumer stage.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_MIN_PHYS_MEM_GB",
        aliases: &[],
        kind: KnobType::U64,
        default: "0",
        description: "Floor on physical RAM (GiB) reported by GlobalMemoryStatusEx.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_MOLTENVK_DYLIB",
        aliases: &["MOLTENVK_DYLIB"],
        kind: KnobType::Path,
        default: "",
        description: "Override path to libMoltenVK.dylib (alias: MOLTENVK_DYLIB).",
        affects_aot_key: false,
        crates: &["port-factory", "port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_MONO_PATH",
        aliases: &["AW2_MONO_PATH"],
        kind: KnobType::Path,
        default: "",
        description: "Override path to host Mono runtime dylib.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_MOUNTS",
        aliases: &["AW2_MOUNTS"],
        kind: KnobType::List,
        default: "",
        description: "Semicolon-separated extra Windows=host directory mounts.",
        affects_aot_key: false,
        crates: &["port-loader"],
    },
    KnobSpec {
        name: "PORT_MSC_COMPUTE_ACCESS",
        aliases: &["AW2_MSC_COMPUTE_ACCESS"],
        kind: KnobType::Bool,
        default: "0",
        description: "Refine ComputeAccess slots/classes from MSC UsedResources/ResourceUsages JSON.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_MSC_STAGE_USAGE",
        aliases: &["AW2_MSC_STAGE_USAGE"],
        kind: KnobType::Bool,
        default: "0",
        description: "Refine graphics/mesh/compute stage usage from MSC ResourceUsages JSON.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_NAN_BOUNDARY",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Check float arguments/outputs for NaN at native middleware call boundaries.",
        affects_aot_key: false,
        crates: &["port-factory", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_NAN_TRACE",
        aliases: &[],
        kind: KnobType::String,
        default: "",
        description: "Configure universal NaN-birth, memory-watch, and host-boundary tracer.",
        affects_aot_key: false,
        crates: &["port-factory", "x86-runtime"],
    },
    KnobSpec {
        name: "PORT_NATIVE_ADMISSION",
        aliases: &[],
        kind: KnobType::Enum(&["", "auto", "strict", "compute", "cs", "off", "1", "0", "on", "true", "yes", "false", "no", "none"]),
        default: "auto",
        description: "Submission-time native DXIL descriptor admission policy (auto probes unguarded compat pipelines once and re-enables compute projection admission after any compute view projection, strict always admits, compute admits all compute while bypassing unguarded compat graphics/mesh, off bypasses unguarded pipelines).",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_NO_ACTIVATE",
        aliases: &["AW2_NO_ACTIVATE"],
        kind: KnobType::Bool,
        default: "0",
        description: "Suppress macOS foreground activation when opening windows.",
        affects_aot_key: false,
        crates: &["port-factory", "port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_NO_BASE_RETRY",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Disable preferred ImageBase ASLR re-exec retries.",
        affects_aot_key: false,
        crates: &["port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_NR",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Enable opt-in post-upscale OpenDLSS-NR (DLSS 5 Neural Rendering) on Metal 4.1 (requires PORT_NR_MODEL).",
        affects_aot_key: false,
        crates: &["d3d12-metal", "port-loader"],
    },
    KnobSpec {
        name: "PORT_NR_AUTO_MASK",
        aliases: &[],
        kind: KnobType::Bool,
        default: "1",
        description: "Enable OpenDLSS-NR auto-mask conditioning channels (1 = enabled, 0 = disabled).",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_NR_COLOR_STRENGTH",
        aliases: &[],
        kind: KnobType::F64,
        default: "1.0",
        description: "OpenDLSS-NR HDR composite chrominance blend strength in [0.0, 1.0].",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_NR_INTENSITY",
        aliases: &[],
        kind: KnobType::F64,
        default: "1.0",
        description: "OpenDLSS-NR output blend intensity against the source proxy in [0.0, 1.0].",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_NR_LOCAL_STRUCTURE",
        aliases: &[],
        kind: KnobType::F64,
        default: "1.0",
        description: "OpenDLSS-NR local structure conditioning strength in [0.0, 2.0].",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_NR_LOCAL_TONE",
        aliases: &[],
        kind: KnobType::F64,
        default: "1.0",
        description: "OpenDLSS-NR local tone conditioning strength in [0.0, 2.0].",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_NR_MODEL",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Directory containing a user-supplied OpenDLSS-NR manifest.json and model/ stage binaries.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "port-loader"],
    },
    KnobSpec {
        name: "PORT_NR_PAPER_WHITE",
        aliases: &[],
        kind: KnobType::F64,
        default: "1.0",
        description: "OpenDLSS-NR HDR scene-linear paper-white scale in [0.05, 10000.0].",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_NR_PRECISION",
        aliases: &[],
        kind: KnobType::Enum(&["", "fast", "int8", "mxint8", "exact"]),
        default: "fast",
        description: "OpenDLSS-NR matrix precision: fast (Metal 4.1 MPP FP8 E4M3), int8 (Metal 4.0+ int8->int32 for M5 NAX), mxint8 (Metal 4.1 27.3+ block-32 UE8M0 int8), or exact (Ada F13/F24 reference).",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_NR_SKIN_STRUCTURE",
        aliases: &[],
        kind: KnobType::F64,
        default: "-1.0",
        description: "OpenDLSS-NR skin structure conditioning strength (<0 follows PORT_NR_LOCAL_STRUCTURE).",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_NR_STYLE",
        aliases: &[],
        kind: KnobType::Enum(&["", "off", "natural", "cinematic"]),
        default: "off",
        description: "OpenDLSS-NR CG2R style preset: off, natural, or cinematic.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_NR_TEMPORAL",
        aliases: &[],
        kind: KnobType::Bool,
        default: "1",
        description: "Enable temporal history accumulation across frames in OpenDLSS-NR.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_NR_VERIFY",
        aliases: &[],
        kind: KnobType::Bool,
        default: "1",
        description: "Verify SHA-256 stage digests when loading an OpenDLSS-NR model manifest.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_NUM_CPUS",
        aliases: &[],
        kind: KnobType::U32,
        default: "0",
        description: "Override logical CPU count reported to Windows (0 = follow PORT_CPU_MODE / host).",
        affects_aot_key: false,
        crates: &["port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_OFFLINE",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Force offline networking mode for directory/auth/HTTP middleware.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_PASS_TIMING",
        aliases: &["AW2_PASS_TIMING"],
        kind: KnobType::Bool,
        default: "0",
        description: "Enable per-pass GPU timestamp profiling on Metal 4.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_PASS_TIMING_COMPUTE_BOUNDARIES",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Set to 1 to bracket compute encoders with command-buffer timestamps during pass timing. Serializing diagnostic only.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_PASS_TIMING_MAX_SLICES",
        aliases: &[],
        kind: KnobType::U32,
        default: "1",
        description: "Limit each command list to 1–8 timestamp slices from the shared pool when pass timing is enabled.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_PC_MAP",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Enable native PC range -> guest instruction RVA/form resolution during PC sampling.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_PC_SAMPLE",
        aliases: &["AW2_PC_SAMPLE"],
        kind: KnobType::U64,
        default: "0",
        description: "Guest PC sampling interval in microseconds (0 = disabled).",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_PC_SAMPLE_DETAIL",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Emit per-stub-offset and per-block-instruction detail rows in PC-sample reports.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_PC_SAMPLE_REPORT_S",
        aliases: &["AW2_PC_SAMPLE_REPORT_S"],
        kind: KnobType::U64,
        default: "10",
        description: "Interval in seconds between PC-sample hotspot reports.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_PERF_LOG",
        aliases: &["PORT_IOS_PERF_LOG"],
        kind: KnobType::Path,
        default: "",
        description: "Path to write periodic frame-time and memory performance CSV/log.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_PIPELINE_TRACE",
        aliases: &["AW2_PIPELINE_TRACE"],
        kind: KnobType::Bool,
        default: "0",
        description: "Capture opt-in GPU pipeline variant inputs and request/ready/first-use lifecycle events.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "port-loader"],
    },
    KnobSpec {
        name: "PORT_PNG_SELFTEST",
        aliases: &["AW2_PNG_SELFTEST"],
        kind: KnobType::Path,
        default: "",
        description: "Write a synthetic PNG self-test image to this path.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_PRECISE_SLEEP",
        aliases: &["AW2_PRECISE_SLEEP"],
        kind: KnobType::Bool,
        default: "0",
        description: "Force mach_wait_until for short Win32 Sleep calls (unset = follow timeBeginPeriod, 0 = force off, 1 = force on).",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_PRECISE_TIMESTAMPS",
        aliases: &["AW2_PRECISE_TIMESTAMPS"],
        kind: KnobType::Bool,
        default: "0",
        description: "Request Precise MTL4TimestampGranularity (may split encoders).",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_PRESENT_BLIT_NARROW",
        aliases: &["AW2_PRESENT_BLIT_NARROW"],
        kind: KnobType::Bool,
        default: "1",
        description: "Use Blit->Blit barrier on dedicated swapchain staging/present queues.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_PRESENT_CAPTURE",
        aliases: &["AW2_PRESENT_CAPTURE"],
        kind: KnobType::Path,
        default: "",
        description: "Base path to dump presented swapchain frames as PNG images.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_PRESENT_CAPTURE_AT",
        aliases: &["AW2_PRESENT_CAPTURE_AT"],
        kind: KnobType::List,
        default: "1",
        description: "Comma-separated frame indices or ranges to capture with PORT_PRESENT_CAPTURE.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_PRESENT_CAPTURE_MAX_IN_FLIGHT",
        aliases: &["AW2_PRESENT_CAPTURE_MAX_IN_FLIGHT"],
        kind: KnobType::U64,
        default: "16",
        description: "Maximum simultaneous in-flight PNG capture jobs for PORT_PRESENT_CAPTURE (1..=128; default 16 on macOS, 8 on iOS, scaling byte cap up to 1 GiB).",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_PRESENT_OFF_MAIN",
        aliases: &["AW2_PRESENT_OFF_MAIN"],
        kind: KnobType::Bool,
        default: "0",
        description: "Offload swapchain backbuffer-to-staging blit onto a dedicated queue (default off: run narrow Fragment|Blit copy on q0 to avoid dual-queue MetalFX/sq arbitration).",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_PREWARM_MSL_CACHE_MIB",
        aliases: &[],
        kind: KnobType::Usize,
        default: "0",
        description: "Extra memory for reusing identical generated DXBC/DXIL Metal libraries during strict in-process offline prewarm (1–1024 MiB, 0 disables reuse).",
        affects_aot_key: false,
        crates: &["port-factory", "port-loader"],
    },
    KnobSpec {
        name: "PORT_PREWARM_SHADERS",
        aliases: &[],
        kind: KnobType::String,
        default: "auto",
        description: "Cold-device shader/PSO auto-prewarm mode: auto, 1/force, or 0/off.",
        affects_aot_key: false,
        crates: &["port-loader"],
    },
    KnobSpec {
        name: "PORT_PREWARM_SHADER_THREADS",
        aliases: &[],
        kind: KnobType::Usize,
        default: "0",
        description: "Parallel worker count for cold-device shader/PSO prewarming (0 = auto).",
        affects_aot_key: false,
        crates: &["d3d12-metal", "port-factory", "port-loader"],
    },
    KnobSpec {
        name: "PORT_PREWARM_TRACE",
        aliases: &["AW2_PREWARM_TRACE"],
        kind: KnobType::Bool,
        default: "0",
        description: "Enable verbose per-shader trace output in dxil-metal prewarm CLI.",
        affects_aot_key: false,
        crates: &["dxil-metal"],
    },
    KnobSpec {
        name: "PORT_PROBE",
        aliases: &["AW2_PROBE"],
        kind: KnobType::String,
        default: "",
        description: "Comma-separated guest VAs or hook names to install diagnostic probes on.",
        affects_aot_key: false,
        crates: &["port-loader"],
    },
    KnobSpec {
        name: "PORT_PSO_CACHE",
        aliases: &["AW2_PSO_CACHE"],
        kind: KnobType::Path,
        default: "",
        description: "Writable Tier-2 MTL4Archive PSO cache directory (0/off disables).",
        affects_aot_key: false,
        crates: &["d3d12-metal", "d3d12-replay", "dxil-metal", "port-factory", "port-loader", "vulkan-metal", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_PSO_HYDRATE",
        aliases: &[],
        kind: KnobType::Bool,
        default: "1",
        description: "Background archive-only warm PSO hydration into memory on macOS warm launches (0/off disables).",
        affects_aot_key: false,
        crates: &["d3d12-metal", "port-loader"],
    },
    KnobSpec {
        name: "PORT_PSO_MANIFEST",
        aliases: &["AW2_PSO_MANIFEST"],
        kind: KnobType::Path,
        default: "",
        description: "Writable directory for portable pipeline recipes (records.p2m and blobs). Set 0 or off to disable recording.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "d3d12-replay", "dxil-metal", "metal-core", "port-factory", "port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_PSO_MANIFEST_FALLBACK",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Additional read-only pipeline recipe directory. Unset it to exclude this input even when automatic cache discovery is disabled.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "d3d12-replay", "dxil-metal", "metal-core", "port-factory", "port-loader", "port-manifest", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_PSO_MAX_ARCHIVES",
        aliases: &["AW2_PSO_MAX_ARCHIVES"],
        kind: KnobType::Usize,
        default: "16",
        description: "Maximum number of rotated MTL4Archive files kept in Tier-2 PSO cache.",
        affects_aot_key: false,
        crates: &["dxil-metal", "port-loader"],
    },
    KnobSpec {
        name: "PORT_PS_SRV_CLASS_EXACT",
        aliases: &["AW2_PS_SRV_CLASS_EXACT"],
        kind: KnobType::Bool,
        default: "1",
        description: "Classify pixel-shader SRVs by resource class for tighter barriers.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_PS_TO_CS_HK_OVERLAP",
        aliases: &["AW2_PS_TO_CS_HK_OVERLAP"],
        kind: KnobType::Bool,
        default: "0",
        description: "Allow pixel-to-compute overlap using SM 6.6 handle-kind proofs.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_PS_TO_CS_OVERLAP",
        aliases: &["AW2_PS_TO_CS_OVERLAP"],
        kind: KnobType::Bool,
        default: "0",
        description: "Allow pixel-shader-to-compute overlap on disjoint resources.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_PS_TO_CS_OVERLAP_V2",
        aliases: &["AW2_PS_TO_CS_OVERLAP_V2"],
        kind: KnobType::Bool,
        default: "0",
        description: "Experimental v2 pixel-shader-to-compute overlap.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_QPC_ISB",
        aliases: &["AW2_QPC_ISB"],
        kind: KnobType::Bool,
        default: "0",
        description: "Emit ISB barrier around QueryPerformanceCounter timer reads.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_QUEUE_START_STAGE_EXACT",
        aliases: &["AW2_QUEUE_START_STAGE_EXACT"],
        kind: KnobType::Bool,
        default: "1",
        description: "Use exact producer stage mask at command-queue start boundaries.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_RAW_MOUSE",
        aliases: &["AW2_RAW_MOUSE"],
        kind: KnobType::String,
        default: "auto",
        description: "Raw mouse input backend mode (auto, gcmouse, nsevent, off).",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_RAYTRACING",
        aliases: &["AW2_RAYTRACING"],
        kind: KnobType::Bool,
        default: "1",
        description: "Expose DXR ray tracing tier support (up to 1.1) on Metal 4 when supported.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_REFRESH_HZ",
        aliases: &["AW2_REFRESH_HZ"],
        kind: KnobType::U32,
        default: "0",
        description: "Override reported display refresh rate in Hz (0 = host display rate).",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_REGISTRY_TSV",
        aliases: &["AW2_REGISTRY_TSV"],
        kind: KnobType::Path,
        default: "",
        description: "Path to additional Windows registry key/value TSV file to import.",
        affects_aot_key: false,
        crates: &["port-factory", "port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_RENDER_DOM_EXACT",
        aliases: &["AW2_RENDER_DOM_EXACT"],
        kind: KnobType::Bool,
        default: "1",
        description: "Use exact render-pass domain tracking for cross-pass hazards.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_RENDER_SPLIT_STAGE_SYNC",
        aliases: &["AW2_RENDER_SPLIT_STAGE_SYNC"],
        kind: KnobType::Bool,
        default: "1",
        description: "Use exact stage sync when splitting a render pass.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_REPORT_JSON",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Path to write a structured JSON boot report on port-runner exit.",
        affects_aot_key: false,
        crates: &["port-loader"],
    },
    KnobSpec {
        name: "PORT_REQUIRED_SHADER_NAMESPACE",
        aliases: &[],
        kind: KnobType::String,
        default: "",
        description: "Internal launcher check. Require a verified shader inventory with this exact namespace.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "dxil-metal", "port-factory", "port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_RETINA",
        aliases: &["AW2_RETINA"],
        kind: KnobType::Bool,
        default: "1",
        description: "Use native Retina backing pixels (0 maps 1 Win32 pixel = 1 macOS point).",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_REUSE_ICB",
        aliases: &["PORT_IOS_REUSE_ICB"],
        kind: KnobType::Bool,
        default: "0",
        description: "Reuse IcbRing and GPU scratch across closed render passes (default 1 on iOS).",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_RO_DSV_DONTCARE",
        aliases: &["AW2_RO_DSV_DONTCARE"],
        kind: KnobType::Bool,
        default: "1",
        description: "Use DontCare store action for read-only depth/stencil attachments.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_RP_DISCARD",
        aliases: &["AW2_RP_DISCARD"],
        kind: KnobType::Bool,
        default: "0",
        description: "Allow DiscardResource to convert render-pass loads/stores to DontCare.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_RP_KEEP_WRITE",
        aliases: &["AW2_RP_KEEP_WRITE"],
        kind: KnobType::Bool,
        default: "1",
        description: "Keep render pass open across non-conflicting write transitions.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_RP_KEEP_WRITE_EXACT",
        aliases: &["AW2_RP_KEEP_WRITE_EXACT"],
        kind: KnobType::Bool,
        default: "1",
        description: "Use exact resource write sets when keeping render passes open.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_RP_SPLIT_EXACT_KEEP",
        aliases: &["AW2_RP_SPLIT_EXACT_KEEP"],
        kind: KnobType::Bool,
        default: "1",
        description: "Preserve exact attachment load/store actions across split render passes.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_RUNNER",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Override path to host port-runner binary used by port-factory.",
        affects_aot_key: false,
        crates: &["port-factory", "port-loader"],
    },
    KnobSpec {
        name: "PORT_RUNNER_EXE",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Override path to port-runner executable used when spawning Windows child processes.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_RUNTIME_SDK",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Verified standalone Runtime directory.",
        affects_aot_key: false,
        crates: &["port-factory"],
    },
    KnobSpec {
        name: "PORT_SCREENSHOT",
        aliases: &["AW2_SCREENSHOT"],
        kind: KnobType::Path,
        default: "",
        description: "Save a window screenshot PNG to this path after startup delay.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_SCREENSHOT_DELAY_MS",
        aliases: &["AW2_SCREENSHOT_DELAY_MS"],
        kind: KnobType::U64,
        default: "3000",
        description: "Delay in milliseconds after window show before capturing PORT_SCREENSHOT.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_SEM_CASCADE",
        aliases: &["AW2_SEM_CASCADE"],
        kind: KnobType::Bool,
        default: "1",
        description: "Use cascading single-waiter wakeup for Win32 semaphores.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_SHADERD",
        aliases: &["AW2_SHADERD"],
        kind: KnobType::Path,
        default: "",
        description: "Override path to out-of-process dxil-metald shader compiler worker.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "dxil-metal", "port-factory", "port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_SHADERD_TIMEOUT_SECS",
        aliases: &["AW2_SHADERD_TIMEOUT_SECS"],
        kind: KnobType::F64,
        default: "60",
        description: "Per-shader timeout in seconds for dxil-metald worker requests (0 = none).",
        affects_aot_key: false,
        crates: &["dxil-metal"],
    },
    KnobSpec {
        name: "PORT_SHADERD_WORKERS",
        aliases: &["AW2_SHADERD_WORKERS"],
        kind: KnobType::Usize,
        default: "",
        description: "Maximum dxil-metald workers. Unset uses available parallelism. An explicit zero limits the pool to one.",
        affects_aot_key: false,
        crates: &["dxil-metal", "port-factory"],
    },
    KnobSpec {
        name: "PORT_SHADER_BACKEND",
        aliases: &["AW2_SHADER_BACKEND"],
        kind: KnobType::Enum(&["auto", "inprocess", "helper", "cache-only"]),
        default: "auto",
        description: "Execution mode. Choose auto, inprocess, helper (dxil-metald) or cache-only. Cache-only fails on misses and is automatic on iOS and in sealed bundles.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "d3d12-replay", "dxil-metal", "port-factory", "port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_SHADER_CACHE",
        aliases: &["AW2_SHADER_CACHE"],
        kind: KnobType::Path,
        default: "",
        description: "Writable Tier-1 shader cache root for .aw2s libraries and metadata. Set 0 or off to disable disk caching.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "d3d12-replay", "dxil-metal", "port-factory", "port-loader", "port-manifest", "vulkan-metal", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_SHADER_CACHE_FALLBACK",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Read-only Tier-1 shader cache root. Set 0, off or none to disable discovery outside sealed bundles. Explicit manifest paths remain separate.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "d3d12-replay", "dxil-metal", "metal-core", "port-factory", "port-loader", "port-manifest", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_SHADER_CACHE_MEM_MB",
        aliases: &[],
        kind: KnobType::U64,
        default: "512",
        description: "In-memory shader cache budget in MiB (default 512 macOS, 32 iOS).",
        affects_aot_key: false,
        crates: &["dxil-metal", "d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_SHADER_COMPILER",
        aliases: &[],
        kind: KnobType::Enum(&["msc", "native", "prefer-native"]),
        default: "native",
        description: "Direct3D compiler policy. Use native (default), msc (reference) or prefer-native (opt in to MSC fallback on macOS). Leave unset to inherit a sealed policy.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "d3d12-replay", "dxil-metal", "port-factory", "port-loader", "vulkan-metal", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_SHADER_FINGERPRINT",
        aliases: &["AW2_SHADER_FINGERPRINT"],
        kind: KnobType::String,
        default: "",
        description: "Select an exact precompiled shader namespace for cache-only lookup. It must match any explicit compiler policy. Sealed bundles supply their own namespace.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "d3d12-replay", "dxil-metal", "metal-core", "port-factory", "port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_SHADER_IMMUTABLE_OPT",
        aliases: &["AW2_SHADER_IMMUTABLE_OPT"],
        kind: KnobType::Bool,
        default: "1",
        description: "Specialize Metal 4 PSO descriptors (disable validation/reflection/linking, fast math).",
        affects_aot_key: false,
        crates: &["d3d12-metal", "d3d12-replay"],
    },
    KnobSpec {
        name: "PORT_SHADER_LINEAR",
        aliases: &[],
        kind: KnobType::Enum(&["0", "1"]),
        default: "0",
        description: "Set 1 before startup to compare the MSC linear layout on eligible direct compute dispatches on macOS. Disabled for cache-only execution and export.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_SHADER_MANIFEST",
        aliases: &["AW2_SHADER_MANIFEST"],
        kind: KnobType::Path,
        default: "",
        description: "Writable Tier-1 request directory containing records.aw2m and input blobs. Set 0 or off to disable recording.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "d3d12-replay", "dxil-metal", "metal-core", "port-factory", "port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_SHADER_MANIFEST_FALLBACK",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Additional read-only Tier-1 request directory containing records.aw2m. Unset it to exclude this explicit input.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "d3d12-replay", "dxil-metal", "port-factory", "port-loader", "port-manifest"],
    },
    KnobSpec {
        name: "PORT_SHADER_PROFILE",
        aliases: &[],
        kind: KnobType::Enum(&["", "strict", "compat", "auto", "debug-faults", "debug_faults"]),
        default: "strict",
        description: "Native DXIL translation profile: strict (default exact reference semantics), compat/auto (MSC-parity fast math, hardware filtering, auto admission, probed Metal 4.1), or debug-faults.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "d3d12-replay", "dxil-metal", "metal-core", "port-factory", "port-loader"],
    },
    KnobSpec {
        name: "PORT_SHADER_PSO_OPT_V2",
        aliases: &["AW2_SHADER_PSO_OPT_V2"],
        kind: KnobType::Bool,
        default: "0",
        description: "Refine SM 6.6 pipeline usage from MSC reflection and elide dead TBDR blend reads.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_SHADER_SELECTION",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Optional port-shader-selection-v1 file for the exact prefer-native build. Listed recipes require native. Unlisted recipes use MSC. Unset allows all eligible recipes.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "d3d12-replay", "dxil-metal", "port-factory", "port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_SHADER_TARGET",
        aliases: &[],
        kind: KnobType::String,
        default: "",
        description: "Metal build platform and minimum OS (macos-X.Y, ios-X.Y or ios-simulator-X.Y). Native defaults to macos-27.0. Mixed builds require macOS. Sealed playback uses the recorded target.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "d3d12-replay", "dxil-metal", "port-factory", "port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_SHADOW",
        aliases: &["AW2_SHADOW"],
        kind: KnobType::String,
        default: "",
        description: "Shadow differential checker configuration string.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_SHADOW_TEST_DUMP",
        aliases: &["AW2_SHADOW_TEST_DUMP"],
        kind: KnobType::Path,
        default: "",
        description: "Directory to dump shadow-checker test artifacts.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_SKIP_UNHANDLED_FILTER",
        aliases: &["AW2_SKIP_UNHANDLED_FILTER"],
        kind: KnobType::Bool,
        default: "0",
        description: "Skip invoking registered SetUnhandledExceptionFilter callbacks.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_SM66_CS_STAGE_EXACT",
        aliases: &["AW2_SM66_CS_STAGE_EXACT"],
        kind: KnobType::Bool,
        default: "1",
        description: "Use zero-salt MSC reflection for exact SM 6.6 compute shader resource usage.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_SM66_GFX_STAGE_EXACT",
        aliases: &["AW2_SM66_GFX_STAGE_EXACT"],
        kind: KnobType::Bool,
        default: "1",
        description: "Use zero-salt MSC reflection for exact SM 6.5/6.6 graphics/mesh stage usage.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_SM66_HANDLE_KIND_EXACT",
        aliases: &["AW2_SM66_HANDLE_KIND_EXACT"],
        kind: KnobType::Bool,
        default: "0",
        description: "Classify SM 6.6 bindless handles by exact SRV/UAV kind.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_SM66_HANDLE_KIND_V2",
        aliases: &["AW2_SM66_HANDLE_KIND_V2"],
        kind: KnobType::Bool,
        default: "1",
        description: "Use zero-salt v2 SM 6.6 bindless handle kind classification.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_SPLIT_COMPUTE_EXACT",
        aliases: &["AW2_SPLIT_COMPUTE_EXACT"],
        kind: KnobType::Bool,
        default: "1",
        description: "Use exact dependency tracking when splitting compute encoders.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_SPLIT_RES_SOFT_SYNC",
        aliases: &["AW2_SPLIT_RES_SOFT_SYNC"],
        kind: KnobType::Bool,
        default: "1",
        description: "Use soft stage sync for split-barrier resource transitions.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_STAGESYNC_BARRIER_V2",
        aliases: &["AW2_STAGESYNC_BARRIER_V2"],
        kind: KnobType::Bool,
        default: "0",
        description: "Experimental v2 stage-sync barrier placement.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_STALL_MS",
        aliases: &["AW2_STALL_MS"],
        kind: KnobType::U64,
        default: "2000",
        description: "Main/render thread stall threshold in milliseconds for stack dump.",
        affects_aot_key: false,
        crates: &["port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_STEAMCLIENT_DYLIB",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Override path to Valve's native arm64 steamclient.dylib.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_STEAM_API_KEY",
        aliases: &[],
        kind: KnobType::String,
        default: "",
        description: "Optional Steam Web API key for port-acquire --store steam list-owned (alternative to macOS Keychain; never logged).",
        affects_aot_key: false,
        crates: &["port-factory"],
    },
    KnobSpec {
        name: "PORT_STEAM_BRANCH_PASSWORD",
        aliases: &[],
        kind: KnobType::String,
        default: "",
        description: "Private beta password passed only to legacy custom download adapters.",
        affects_aot_key: false,
        crates: &["port-factory"],
    },
    KnobSpec {
        name: "PORT_STEAM_HOME",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Override Steam config/library root directory used by port-acquire --store steam.",
        affects_aot_key: false,
        crates: &["port-factory"],
    },
    KnobSpec {
        name: "PORT_STEAM_NATIVE",
        aliases: &[],
        kind: KnobType::Bool,
        default: "1",
        description: "Enable dynamic native Apple Silicon steamclient.dylib IPC bridge.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_STEAM_USER",
        aliases: &[],
        kind: KnobType::String,
        default: "",
        description: "Optional default Steam account name for port-acquire --store steam (never a password).",
        affects_aot_key: false,
        crates: &["port-factory"],
    },
    KnobSpec {
        name: "PORT_STEAM_WEB_API_KEY",
        aliases: &[],
        kind: KnobType::String,
        default: "",
        description: "Optional GetOwnedGames key for store list-owned.",
        affects_aot_key: false,
        crates: &["port-factory"],
    },
    KnobSpec {
        name: "PORT_STORE_DIR",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Private store profiles and active account metadata.",
        affects_aot_key: false,
        crates: &["port-factory"],
    },
    KnobSpec {
        name: "PORT_STRICT_HOST_THUNK",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Panic immediately when call_va8/call_va8_xmm/call_va8_caught refuses an unregistered host __TEXT target.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_STUB_BASELINE_JSON",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Path to a previous runtime stub summary JSON to diff against on exit.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_STUB_SUMMARY_JSON",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Path to write a ranked JSON summary of runtime stubs hit during execution.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_SUBMIT_COALESCE",
        aliases: &["AW2_SUBMIT_COALESCE"],
        kind: KnobType::Bool,
        default: "1",
        description: "Elide 0-work command-buffer commits and redundant ExecuteCommandLists events.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "d3d12-replay", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_SUBRANGE_UAV_BARRIER",
        aliases: &["AW2_SUBRANGE_UAV_BARRIER"],
        kind: KnobType::Bool,
        default: "1",
        description: "Track subresource/subrange UAV barriers instead of whole-resource barriers.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_SYMBOLS",
        aliases: &["AW2_SYMBOLS"],
        kind: KnobType::Path,
        default: "",
        description: "Override path or disable (0) symbol table preloading for crash reports.",
        affects_aot_key: false,
        crates: &["port-loader"],
    },
    KnobSpec {
        name: "PORT_SYNC_CLIPBOARD",
        aliases: &["AW2_SYNC_CLIPBOARD"],
        kind: KnobType::Bool,
        default: "1",
        description: "Synchronize Win32 clipboard with macOS NSPasteboard.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_TEMPORAL_BACKEND",
        aliases: &[],
        kind: KnobType::Enum(&["", "auto", "compute", "taau", "gpu", "metalfx", "mfx", "ane"]),
        default: "auto",
        description: "Temporal upscaling backend (auto uses GPU-compute port_taau on macOS Apple9 under compat shader profiles to avoid the synchronous ANE preCommit stall and MetalFX Temporal elsewhere; compute forces port_taau; metalfx forces MetalFX Temporal).",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_TEST_GAMEPAD",
        aliases: &["AW2_TEST_GAMEPAD"],
        kind: KnobType::Bool,
        default: "0",
        description: "Gate interactive physical-gamepad integration test.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_TEST_GAMEPAD_SECS",
        aliases: &["AW2_TEST_GAMEPAD_SECS"],
        kind: KnobType::U64,
        default: "10",
        description: "Duration in seconds for interactive physical-gamepad test.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_TEST_MOLTENVK",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Enable live MoltenVK Vulkan integration tests.",
        affects_aot_key: false,
        crates: &["port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_TEST_ZLIB_DLL",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Optional path to zlib1.dll for port-factory scaffold integration tests.",
        affects_aot_key: false,
        crates: &["port-factory"],
    },
    KnobSpec {
        name: "PORT_TEXTURE_VIEW_POOL",
        aliases: &[],
        kind: KnobType::Bool,
        default: "1",
        description: "Back shader-visible D3D12 texture and typed-buffer views with Metal 4 MTLTextureViewPool.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_TG_COALESCE",
        aliases: &[],
        kind: KnobType::Bool,
        default: "1",
        description: "Enable compiler-proven native DXIL compute threadgroup coalescing (default 1; set 0 to disable).",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_THREAD_PRIORITY",
        aliases: &["AW2_THREAD_PRIORITY"],
        kind: KnobType::Bool,
        default: "1",
        description: "Apply Win32 thread priority to macOS pthread QoS mapping.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_TRACE_EAT",
        aliases: &["AW2_TRACE_EAT"],
        kind: KnobType::Bool,
        default: "0",
        description: "Trace export-address-table lookup and routing calls.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_UAV0_CLEAR_OVERLAP",
        aliases: &["AW2_UAV0_CLEAR_OVERLAP"],
        kind: KnobType::Bool,
        default: "1",
        description: "Allow non-overlapping clears across UAV-all barriers.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_UPDATE_URL",
        aliases: &[],
        kind: KnobType::String,
        default: "",
        description: "HTTPS URL of the ASPF release manifest.",
        affects_aot_key: false,
        crates: &["port-factory"],
    },
    KnobSpec {
        name: "PORT_UPSCALER",
        aliases: &[],
        kind: KnobType::Enum(&["temporal", "spatial", "off"]),
        default: "temporal",
        description: "MetalFX upscaler mode: temporal (default, MTL4FXTemporalScaler), spatial (MTL4FXSpatialScaler / 1:1 blit copy, no temporal AA), or off (bilinear compute / 1:1 blit copy, MetalFX disabled).",
        affects_aot_key: false,
        crates: &["d3d12-metal", "port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_V8_JITLESS",
        aliases: &["AW2_V8_JITLESS"],
        kind: KnobType::Bool,
        default: "0",
        description: "Force embedded V8 engines into --jitless mode (no guest RWX JIT).",
        affects_aot_key: false,
        crates: &["port-loader"],
    },
    KnobSpec {
        name: "PORT_V8_REGFILE",
        aliases: &["AW2_V8_REGFILE"],
        kind: KnobType::Bool,
        default: "1",
        description: "Enable DF_REGFILE builtin installation and routing for V8 lifts.",
        affects_aot_key: false,
        crates: &["x86-runtime"],
    },
    KnobSpec {
        name: "PORT_VORBIS_FLOOR",
        aliases: &["AW2_VORBIS_FLOOR"],
        kind: KnobType::Enum(&["ak", "libvorbis"]),
        default: "ak",
        description: "Wwise Vorbis floor synthesis mode: 'ak' or 'libvorbis'.",
        affects_aot_key: false,
        crates: &["wwise-audio"],
    },
    KnobSpec {
        name: "PORT_VRAM_MB",
        aliases: &["AW2_VRAM_MB"],
        kind: KnobType::U64,
        default: "0",
        description: "Override reported dedicated GPU VRAM in MiB (0 = device default).",
        affects_aot_key: false,
        crates: &["metal-core"],
    },
    KnobSpec {
        name: "PORT_VSYNC",
        aliases: &["AW2_VSYNC"],
        kind: KnobType::Bool,
        default: "1",
        description: "Enable display-synced presentation (0/false/off disables VSync).",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_VS_BUF_DEFER_EXACT",
        aliases: &["AW2_VS_BUF_DEFER_EXACT"],
        kind: KnobType::Bool,
        default: "1",
        description: "Defer vertex-buffer transition barriers to exact vertex stage consumption.",
        affects_aot_key: false,
        crates: &["d3d12-metal"],
    },
    KnobSpec {
        name: "PORT_VULKAN_BACKEND",
        aliases: &[],
        kind: KnobType::Enum(&["auto", "native", "moltenvk", "none", "off"]),
        default: "auto",
        description: "Select Vulkan backend for vulkan-1.dll: auto (built-in vulkan-metal unless PORT_VULKAN_DYLIB or a signed MoltenVK package is set), native (built-in vulkan-metal, zero MoltenVK), moltenvk (external ICD dylib), or none/off.",
        affects_aot_key: false,
        crates: &["port-factory", "port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_VULKAN_DYLIB",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Override path to Vulkan loader or MoltenVK dylib for vulkan-1.dll.",
        affects_aot_key: false,
        crates: &["dxil-metal", "port-factory", "port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_VULKAN_MESH_STAGES",
        aliases: &[],
        kind: KnobType::Bool,
        default: "1",
        description: "Run Vulkan geometry and tessellation pipelines as Metal 4 object and mesh functions inside the render pass (0 always uses the compute pre-passes).",
        affects_aot_key: false,
        crates: &["vulkan-metal"],
    },
    KnobSpec {
        name: "PORT_VULKAN_SEALED_STATS",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Build the instrumented pipeline-statistics programs into sealed bundles and report pipelineStatisticsQuery when playing one back. Set it in game.toml so that the bundler and the player agree.",
        affects_aot_key: false,
        crates: &["d3d12-metal", "dxil-metal", "port-factory", "vulkan-metal"],
    },
    KnobSpec {
        name: "PORT_VULKAN_SHADER_MODE",
        aliases: &[],
        kind: KnobType::Enum(&["off", "passthrough", "spirv", "spirv-required", "mixed-msl", "mixed-msl-required", "direct-msl", "direct-msl-required", "capture", "cache-only"]),
        default: "off",
        description: "Select Vulkan passthrough, optimized SPIR-V, mixed or direct Metal source, portable capture, or cache-only playback. Required modes, capture and playback reject unsupported batches.",
        affects_aot_key: false,
        crates: &["dxil-metal", "port-factory", "port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_VULKAN_SHADER_STORE",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Vulkan capture output directory in capture mode or verified Metal library store directory in cache-only mode.",
        affects_aot_key: false,
        crates: &["dxil-metal", "port-factory", "port-loader", "win32-rt"],
    },
    KnobSpec {
        name: "PORT_WAIT_DEBUGGER",
        aliases: &["AW2_WAIT_DEBUGGER"],
        kind: KnobType::U64,
        default: "0",
        description: "Seconds to pause after PE mapping so tools/lldb.sh can attach by PID.",
        affects_aot_key: false,
        crates: &["port-loader"],
    },
    KnobSpec {
        name: "PORT_WAIT_SPIN_US",
        aliases: &["AW2_WAIT_SPIN_US"],
        kind: KnobType::U64,
        default: "16",
        description: "Maximum adaptive spin duration in microseconds before parking Win32 wait objects (0 disables spin).",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_WAIT_TRACE",
        aliases: &[],
        kind: KnobType::Bool,
        default: "0",
        description: "Enable bounded per-thread wait-to-wake causality tracing for hitch and stall attribution.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_WAIT_TRACE_OUT",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Write structured JSONL wait-to-wake hitch analysis records to this path (implies PORT_WAIT_TRACE=1).",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_WAKE_STATS",
        aliases: &["AW2_WAKE_STATS"],
        kind: KnobType::Bool,
        default: "0",
        description: "Log Win32 wait/wake contention statistics.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_WINDOW_SIZE",
        aliases: &["AW2_WINDOW_SIZE"],
        kind: KnobType::String,
        default: "",
        description: "Override initial Win32 window dimensions as WxH.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_WORKSPACE",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Development workspace root.",
        affects_aot_key: false,
        crates: &["port-factory"],
    },
    KnobSpec {
        name: "PORT_WPAD_URL",
        aliases: &["WPAD_URL"],
        kind: KnobType::String,
        default: "",
        description: "Override WPAD auto-proxy PAC URL returned by jsproxy.dll!DetectAutoProxyUrl.",
        affects_aot_key: false,
        crates: &["win32-rt"],
    },
    KnobSpec {
        name: "PORT_X86_VERIFY",
        aliases: &[],
        kind: KnobType::Path,
        default: "",
        description: "Override path to x86_verify helper binary for port-factory verify-x86.",
        affects_aot_key: false,
        crates: &["port-factory"],
    },
    KnobSpec {
        name: "TRANSLATOR_HOME",
        aliases: &["AW2_DRIVE_C"],
        kind: KnobType::Path,
        default: "~/Translator",
        description: "Virtual Windows C:\\ root directory (alias: AW2_DRIVE_C).",
        affects_aot_key: false,
        crates: &["d3d12-metal", "dxil-metal", "port-factory", "port-loader", "port-manifest", "win32-rt"],
    },

];

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{BTreeSet, HashSet};
    use std::path::PathBuf;

    /// Standard host OS, Cargo, toolchain, SDK, and subprocess-test harness env vars
    /// that are intentionally external to the Port Factory knob registry.
    const STANDARD_EXTERNAL_ENV_VARS: &[&str] = &[
        "CARGO_CFG_FEATURE",
        "CARGO_MANIFEST_DIR",
        "CARGO_PKG_NAME",
        "CARGO_TARGET_DIR",
        "CHILD_TAG",
        "CLAUDECODE",
        "CONTROLLER_THREAD_ID",
        "DEVELOPER_DIR",
        "DOTNET_ROOT",
        "HOME",
        "HOST_ONLY_GUEST_PROC_MARKER",
        "LOGNAME",
        "MTL_CAPTURE_ENABLED",
        "OUT_DIR",
        "PATH",
        "PE_DUMP_DELAY",
        "ROSETTA_ADVERTISE_AVX",
        "RUST_LOG",
        "STEAM_APPID",
        "STEAM_USER",
        "CFFIXED_USER_HOME",
        "LEGENDARY_CONFIG_PATH",
        "BROWSER",
        "SteamAppId",
        "SteamGameId",
        "TARGET",
        "TZ",
        "USER",
        "VGMSTREAM_CLI",
        "VULKAN_SDK",
        "ZIG",
    ];

    /// Non-knob `PORT_*` string literals used as prefixes or unit-test sentinels.
    const ALLOWED_NON_KNOB_PORT_LITERALS: &[&str] = &[
        "PORT_ENV_",
        "PORT_AOT_",
        "PORT_PSO_",
        "PORT_SHADER_",
        "PORT_LATE_MARKER_TEST",
        "PORT_VK_SHADER", // Vulkan log prefix.
    ];

    // These inputs have no game.toml representation. Keep them out of KNOBS so
    // startup cannot inject worker arguments or advertise test fixtures to players.
    // The audit checks both directions of the consumer list and the source context.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Scope {
        Build,
        Host,
        Internal,
        TestInput,
        TestChild,
    }

    use Scope::*;

    const OTHER_ENV: &[(&str, Scope, &[&str])] = &[
        // dxil-metal/build.rs supplies this identity to env! at compile time.
        ("PORT_SHADER_BUILD", Build, &["dxil-metal"]),
        // Apple tool settings used by the target probe, timing reports and tests.
        ("DYLD_FALLBACK_LIBRARY_PATH", Host, &["port-factory"]),
        ("IPHONEOS_DEPLOYMENT_TARGET", Host, &["dxil-metal", "port-factory", "x86-runtime"]),
        ("MACOSX_DEPLOYMENT_TARGET", Host, &["dxil-metal", "port-factory"]),
        ("MTL_DEBUG_LAYER", Host, &["d3d12-metal", "d3d12-replay", "dxil-metal", "port-factory", "port-loader"]),
        ("MTL_SHADER_COMPILER_CACHE_DIR", Host, &["port-loader"]),
        ("MTL_SHADER_VALIDATION", Host, &["d3d12-metal", "d3d12-replay", "dxil-metal", "port-factory", "port-loader"]),
        ("MTL_SHADER_VALIDATION_REPORT_TO_STDERR", Host, &["d3d12-metal", "d3d12-replay", "dxil-metal", "port-factory", "port-loader"]),
        // pso-prewarm passes a verified inventory root, an optional writable
        // cache base, or a destination for legacy reflection to its runner.
        ("PORT_PRECOMPILED_GPU_FAMILY", Internal, &["dxil-metal", "port-factory"]),
        ("PORT_PRECOMPILED_IOS_STAGE_REPLAY", Internal, &["d3d12-metal", "port-factory", "sm13-metal"]),
        ("PORT_PRECOMPILED_REPLAY_ROOT", Internal, &["port-factory", "port-loader"]),
        ("PORT_PRECOMPILED_REPLAY_CACHE", Internal, &["port-factory", "port-loader"]),
        ("PORT_PRECOMPILED_EXPORT_REFLECTION", Internal, &["dxil-metal", "port-factory", "port-loader"]),

        // Optional inputs supplied by developers to the indicated test suites.
        // Some switches check presence, others require exactly "1". Do not
        // normalize these through the manifest's boolean conversion.
        ("PORT_D3D11_SDL_SOURCE", TestInput, &["port-loader"]),
        ("PORT_DLSS45_PARITY_DIR", TestInput, &["d3d12-metal"]),
        ("PORT_DXBC_COMPARE_SHIFTED", TestInput, &["dxil-metal"]),
        ("PORT_DXBC_PSO_MANIFEST", TestInput, &["dxil-metal"]),
        ("PORT_GEOMETRY_MANIFEST", TestInput, &["d3d12-metal"]),
        ("PORT_GEOMETRY_TEST_MSC_COMBINED", TestInput, &["d3d12-metal"]),
        ("PORT_INTERP_BENCH_PE", TestInput, &["x86-runtime"]),
        ("PORT_NATIVE_DXIL_ASSERT_NO_CONVERTER", TestInput, &["dxil-metal"]),
        ("PORT_NATIVE_DXIL_CASE", TestInput, &["dxil-metal"]),
        ("PORT_NATIVE_DXIL_CASES", TestInput, &["dxil-metal"]),
        ("PORT_NATIVE_DXIL_COPY", TestInput, &["dxil-metal"]),
        ("PORT_NATIVE_DXIL_MANIFEST", TestInput, &["d3d12-metal", "d3d12-replay", "dxil-metal"]),
        ("PORT_NATIVE_RAY_CLOSEST", TestInput, &["d3d12-metal"]),
        ("PORT_NATIVE_RAY_DISTANCE_LIBRARY", TestInput, &["d3d12-metal"]),
        ("PORT_NATIVE_RAY_LIBRARIES", TestInput, &["dxil-metal"]),
        ("PORT_NATIVE_RAY_MISS", TestInput, &["d3d12-metal"]),
        ("PORT_NATIVE_RAY_TEXTURE_CASE", TestInput, &["d3d12-metal"]),
        ("PORT_NR_BENCH", TestInput, &["d3d12-metal"]),
        ("PORT_NR_NUMERICS_BIN", TestInput, &["d3d12-metal"]),
        ("PORT_RAY_QUERY_MANIFEST", TestInput, &["d3d12-metal", "dxil-metal"]),
        ("PORT_REQUIRE_NATIVE_TESTS", TestInput, &["d3d12-metal", "dxil-metal", "port-loader", "win32-rt"]),
        // External ANGLE blit headers and SDL2 shader source for the SM1–3 guest tests.
        ("PORT_SM13_ANGLE_DIR", TestInput, &["port-loader"]),
        ("PORT_SM13_SDL_SOURCE", TestInput, &["port-loader"]),
        ("PORT_TESS_REFERENCE", TestInput, &["dxil-metal"]),
        ("PORT_TEST_ADVANCED_OUT", TestInput, &["port-loader"]),
        ("PORT_TEST_COUNTER_CS", TestInput, &["d3d12-replay", "dxil-metal"]),
        ("PORT_TEST_COUNTER_PIXEL_WORD", TestInput, &["d3d12-replay"]),
        ("PORT_TEST_GATHER_CASES", TestInput, &["d3d12-metal"]),
        ("PORT_TEST_GATHER_MANIFEST", TestInput, &["d3d12-metal"]),
        ("PORT_TEST_DEPTH_REPLAY", TestChild, &["d3d12-metal"]),
        ("PORT_TEST_GATHER_REPLAY", TestChild, &["d3d12-metal"]),
        ("PORT_TEST_GATHER_ROOT", TestChild, &["d3d12-metal"]),
        ("PORT_TEST_LINE_BUNDLE", TestChild, &["d3d12-metal"]),
        ("PORT_TEST_LINE_CONVERTER", TestChild, &["d3d12-metal"]),
        ("PORT_TEST_LINE_PLAYER", TestChild, &["d3d12-metal"]),
        ("PORT_TEST_PRIVATE_FD_ROOT", TestChild, &["win32-rt"]),
        ("PORT_TEST_COUNTER_WORDS", TestInput, &["dxil-metal"]),
        ("PORT_TEST_DXBC_MANIFEST", TestInput, &["d3d12-metal", "dxil-metal"]),
        ("PORT_TEST_GRAPHICS_KEYS", TestInput, &["d3d12-metal"]),
        ("PORT_TEST_GRAPHICS_LIBRARIES", TestInput, &["dxil-metal"]),
        ("PORT_TEST_GRAPHICS_MANIFEST", TestInput, &["d3d12-metal", "dxil-metal"]),
        ("PORT_TEST_INTERP_LOOPS", TestInput, &["port-loader"]),
        // The linear trials take a recipe directory, shader hash or list, and
        // comma-separated words for constants, input and expected output.
        ("PORT_TEST_LINEAR_CONSTANTS", TestInput, &["d3d12-metal"]),
        ("PORT_TEST_LINEAR_CS", TestInput, &["d3d12-metal"]),
        ("PORT_TEST_LINEAR_EXPECT", TestInput, &["d3d12-metal"]),
        ("PORT_TEST_LINEAR_INPUT", TestInput, &["d3d12-metal"]),
        ("PORT_TEST_LINEAR_LIST", TestInput, &["d3d12-metal"]),
        ("PORT_TEST_LINEAR_MANIFEST", TestInput, &["d3d12-metal"]),
        ("PORT_TEST_MESH_CACHE", TestInput, &["d3d12-metal"]),
        ("PORT_TEST_MESH_PROBES", TestInput, &["d3d12-metal"]),
        ("PORT_TEST_PRECOMPILED_V1", TestInput, &["port-factory"]),
        ("PORT_TEST_RAY_QUERY_BOUNDARIES", TestInput, &["d3d12-metal"]),
        ("PORT_TEST_SPIRV_VAL", TestInput, &["dxil-metal", "port-loader"]),
        ("PORT_TEST_STRICT_TYPED_MSC", TestInput, &["d3d12-metal"]),
        ("PORT_TEST_STRICT_WARP", TestInput, &["d3d12-metal"]),
        ("PORT_TEST_TESS_COLOR_EXPECT", TestInput, &["d3d12-metal"]),
        ("PORT_TEST_TESS_COLOR_RECORD", TestInput, &["d3d12-metal"]),
        ("PORT_TEST_TESS_DEPTH", TestInput, &["d3d12-metal"]),
        ("PORT_TEST_TESS_DEPTH_DUMP", TestInput, &["d3d12-metal"]),
        ("PORT_TEST_TESS_IOS", TestInput, &["dxil-metal"]),
        ("PORT_TEST_TESS_LIBRARIES", TestInput, &["dxil-metal"]),
        ("PORT_TEST_TESS_MANIFEST", TestInput, &["d3d12-metal", "dxil-metal"]),
        ("PORT_TEST_TESS_ORIGINAL", TestInput, &["d3d12-metal"]),
        ("PORT_TEST_ORDERED_COUNTS", TestInput, &["d3d12-metal"]),
        ("PORT_TEST_SEALED_PLAYER", TestChild, &["d3d12-metal"]),
        ("PORT_TEST_SELECTED", TestChild, &["dxil-metal"]),
        ("PORT_TEST_STAGE_REUSE", TestChild, &["dxil-metal"]),
        ("PORT_TEST_UAV_KEY", TestInput, &["d3d12-metal", "win32-rt"]),
        ("PORT_TEST_UAV_MANIFEST", TestInput, &["d3d12-metal", "win32-rt"]),
        ("PORT_TEST_UAV_WORDS", TestInput, &["d3d12-metal", "win32-rt"]),
        ("PORT_TEST_TENSOR_DIR", TestInput, &["dxil-metal"]),
        ("PORT_TEST_VULKAN_KIT", TestInput, &["port-loader"]),
        ("PORT_TEST_VULKAN_PACKAGE", TestInput, &["port-factory"]),
        ("PORT_TEST_VULKAN_RECOVERY", TestInput, &["dxil-metal"]),
        ("PORT_TEST_VULKAN_REPLAY_DYLIB", TestInput, &["port-loader"]),
        ("PORT_TEST_VULKAN_SAMPLES", TestInput, &["dxil-metal", "port-loader"]),
        ("PORT_TEST_VULKAN_STOCK_DYLIB", TestInput, &["port-loader"]),
        ("PORT_TEST_VULKAN_STORE_OUT", TestInput, &["port-loader"]),
        ("PORT_TEST_WAVE_TEXTURE_CASES", TestInput, &["dxil-metal"]),
        ("PORT_TYPED_BUFFER_CASES", TestInput, &["d3d12-metal"]),
        ("PORT_TYPED_BUFFER_MANIFESTS", TestInput, &["d3d12-metal"]),
        ("PORT_TYPED_BUFFER_PREVIOUS_CACHE", TestInput, &["d3d12-metal"]),

        // Private subprocess arguments set by the test harness itself.
        ("D3D12_REPLAY_TEST_CASE", TestChild, &["d3d12-replay"]),
        ("D3D12_VALIDATION_CASE", TestChild, &["d3d12-metal"]),
        ("DXIL_METALD_TEST_ROLE", TestChild, &["dxil-metal"]),
        ("PF_GEOMETRY_TEST_CHILD", TestChild, &["d3d12-metal"]),
        ("PF_LINKED_CONTROL_CHILD", TestChild, &["d3d12-metal"]),
        ("PF_LINKED_MODE", TestChild, &["d3d12-metal"]),
        ("PF_MEASURE_TEST", TestChild, &["d3d12-replay"]),
        ("PORT_COVERAGE_SETUP_CHILD", TestChild, &["d3d12-metal"]),
        ("PORT_COVERAGE_TEST_CHILD", TestChild, &["d3d12-metal"]),
        ("PORT_DXR_CHILD", TestChild, &["d3d12-metal"]),
        ("PORT_SM13_TEST_BASE", TestChild, &["d3d12-metal"]),
        ("PORT_SM13_TEST_PHASE", TestChild, &["d3d12-metal"]),
        ("PORT_TEST_ACTIVATE_INVENTORY", TestChild, &["dxil-metal"]),
        ("PORT_TEST_GL_CONTEXT_CHILD", TestChild, &["win32-rt"]),
        ("PORT_TEST_CONVERSION_CHILD", TestChild, &["port-factory"]),
        ("PORT_TEST_POLICY_CHILD", TestChild, &["dxil-metal"]),
        ("PORT_TEST_GRAPHICS_CHILD", TestChild, &["dxil-metal"]),
        ("PORT_TEST_MESH_CACHE_CHILD", TestChild, &["d3d12-metal"]),
        ("PORT_TEST_NATIVE_CHILD", TestChild, &["d3d12-metal", "d3d12-replay", "dxil-metal", "win32-rt"]),
        ("PORT_TEST_OPENGL_TOOLS_CHILD", TestChild, &["dxil-metal"]),
        ("PORT_TEST_RAY_SELECTION_PHASE", TestChild, &["d3d12-metal"]),
        ("PORT_TEST_RAY_SELECTION_ROOT", TestChild, &["d3d12-metal"]),
        ("PORT_TEST_RECORDED_GRAPHICS_CHILD", TestChild, &["d3d12-metal"]),
        ("PORT_TEST_SELECTION_MODE", TestChild, &["dxil-metal"]),
        ("PORT_TEST_ROOT_RESET_NS", TestChild, &["d3d12-metal"]),
        ("PORT_TEST_ORDERED_V1_MODE", TestChild, &["d3d12-metal"]),
        ("PORT_TEST_OPENGL_WRONG_TARGET", TestChild, &["dxil-metal"]),
        ("PORT_TEST_SELECTION_ROOT", TestChild, &["dxil-metal"]),
        ("PORT_TEST_SM13_CHILD", TestChild, &["dxil-metal"]),
        ("PORT_TEST_SPIRV_REPLAY_KEY", TestChild, &["dxil-metal"]),
        ("PORT_TEST_STANDALONE_CHILD", TestChild, &["dxil-metal"]),
        ("PORT_TEST_STRICT_PROBE_CHILD", TestChild, &["d3d12-metal"]),
        ("PORT_TEST_WAVE_CHILD", TestChild, &["d3d12-metal"]),
        ("PORT_TYPED_TEST_RESULT", TestChild, &["d3d12-metal"]),
    ];

    fn workspace_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf()
    }

    fn collect_rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
        let entries = std::fs::read_dir(dir)
            .unwrap_or_else(|e| panic!("reading {}: {e}", dir.display()));
        for entry in entries {
            let p = entry.unwrap().path();
            if p.is_dir() {
                if p.file_name().is_some_and(|n| n == "target") {
                    continue;
                }
                collect_rs_files(&p, out);
            } else if p.extension().is_some_and(|e| e == "rs") {
                out.push(p);
            }
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Access {
        Read,
        BuildMacro,
        Literal,
    }

    #[derive(Debug)]
    struct EnvUse {
        line: usize,
        name: String,
        access: Access,
        in_test: bool,
    }

    #[derive(Default)]
    struct Source {
        uses: Vec<EnvUse>,
        test_modules: Vec<String>,
    }

    // Recognize the test gates used here, after masking comments and literals.
    // An unfamiliar condition stays subject to the production checks.
    fn test_gate(header: &str) -> bool {
        for attribute in header.split_inclusive(']') {
            if !attribute.trim_start().starts_with('#') {
                break;
            }
            let compact: String = attribute.split_whitespace().collect();
            if matches!(compact.as_str(), "#[test]" | "#[cfg(test)]")
                || compact.starts_with("#[cfg(all(test,")
            {
                return true;
            }
        }
        false
    }

    /// Collect literal environment reads and references to known or project
    /// names once per occurrence. This source check does not expand macros.
    /// Track test bodies up to their matching brace, including nested scopes.
    fn scan_rust_env_reads(src: &str) -> Source {
        let bytes = src.as_bytes();
        let n = bytes.len();
        let mut i = 0usize;
        let mut line = 1usize;

        let mut source = Source::default();
        let mut bodies = Vec::new();
        let mut code_buf = String::new();

        while i < n {
            let b = bytes[i];
            let in_test = bodies.last().copied().unwrap_or(false);
            if b == b'\n' {
                line += 1;
                code_buf.push('\n');
                i += 1;
                continue;
            }
            // Line comment `// ...`
            if b == b'/' && i + 1 < n && bytes[i + 1] == b'/' {
                i += 2;
                while i < n && bytes[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            // Block comment `/* ... */` (supports Rust nesting)
            if b == b'/' && i + 1 < n && bytes[i + 1] == b'*' {
                let mut depth = 1usize;
                i += 2;
                while i < n && depth > 0 {
                    if bytes[i] == b'\n' {
                        line += 1;
                    }
                    if bytes[i] == b'/' && i + 1 < n && bytes[i + 1] == b'*' {
                        depth += 1;
                        i += 2;
                    } else if bytes[i] == b'*' && i + 1 < n && bytes[i + 1] == b'/' {
                        depth -= 1;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                code_buf.push(' ');
                continue;
            }
            // Raw string literal `r"..."`, `r#"..."#`, `br#"..."#`, `cr#"..."#`
            let raw_start = if b == b'r' {
                Some(i + 1)
            } else if (b == b'b' || b == b'c') && i + 1 < n && bytes[i + 1] == b'r' {
                Some(i + 2)
            } else {
                None
            };
            if let Some(mut j) = raw_start {
                let prev_ident = i > 0 && (bytes[i - 1].is_ascii_alphanumeric() || bytes[i - 1] == b'_');
                if !prev_ident {
                    let mut hashes = 0usize;
                    while j < n && bytes[j] == b'#' {
                        hashes += 1;
                        j += 1;
                    }
                    if j < n && bytes[j] == b'"' {
                        j += 1;
                        let content_start = j;
                        let lit_line = line;
                        while j < n {
                            if bytes[j] == b'\n' {
                                line += 1;
                            }
                            if bytes[j] == b'"' {
                                let mut h = 0usize;
                                while h < hashes && j + 1 + h < n && bytes[j + 1 + h] == b'#' {
                                    h += 1;
                                }
                                if h == hashes {
                                    let lit = &src[content_start..j];
                                    record_string_lit(&code_buf, lit_line, lit, in_test, &mut source);
                                    i = j + 1 + hashes;
                                    code_buf.push_str("\"\"");
                                    break;
                                }
                            }
                            j += 1;
                        }
                        if j >= n {
                            break;
                        }
                        continue;
                    }
                }
            }
            // Char literal `'a'` or `'\''` (must not confuse lifetime `'static`)
            if b == b'\'' {
                if i + 2 < n && bytes[i + 1] == b'\\' {
                    // escaped char literal like '\'' or '\n' or '\x7f'
                    let mut j = i + 3;
                    while j < n && bytes[j] != b'\'' && bytes[j] != b'\n' && j - i < 12 {
                        j += 1;
                    }
                    if j < n && bytes[j] == b'\'' {
                        code_buf.push_str("''");
                        i = j + 1;
                        continue;
                    }
                } else if i + 2 < n && bytes[i + 2] == b'\'' {
                    code_buf.push_str("''");
                    i += 3;
                    continue;
                }
            }
            // Normal string literal `"..."`
            if b == b'"' {
                let lit_line = line;
                i += 1;
                let mut lit = String::new();
                while i < n {
                    let ch = bytes[i];
                    if ch == b'\n' {
                        line += 1;
                    }
                    if ch == b'\\' && i + 1 < n {
                        lit.push(bytes[i + 1] as char);
                        if bytes[i + 1] == b'\n' {
                            line += 1;
                        }
                        i += 2;
                        continue;
                    }
                    if ch == b'"' {
                        i += 1;
                        break;
                    }
                    lit.push(ch as char);
                    i += 1;
                }
                record_string_lit(&code_buf, lit_line, &lit, in_test, &mut source);
                code_buf.push_str("\"\"");
                continue;
            }

            match b {
                b'{' => {
                    bodies.push(in_test || test_gate(&code_buf));
                    code_buf.clear();
                }
                b'}' => {
                    bodies.pop();
                    code_buf.clear();
                }
                b';' => {
                    // A top-level gated `mod name;` also protects the separate
                    // source file and its child modules under Rust's usual paths.
                    if bodies.is_empty() && test_gate(&code_buf) {
                        let item = code_buf.rsplit(']').next().unwrap();
                        let mut words = item.split_whitespace().rev();
                        if let (Some(name), Some("mod")) = (words.next(), words.next()) {
                            source.test_modules.push(name.to_owned());
                        }
                    }
                    code_buf.clear();
                }
                _ => code_buf.push(b as char),
            }
            i += 1;
        }

        source
    }

    // Include setters and indirect references, even for names without a
    // project prefix (e.g. a subprocess overriding METAL_IRCONVERTER_DYLIB).
    fn is_env_literal(s: &str) -> bool {
        if !s.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_') {
            return false;
        }
        // Subprocesses filter inherited environments by bare namespace prefix.
        let suffix = s.strip_prefix("PORT_").or_else(|| s.strip_prefix("AW2_"));
        suffix.is_some_and(|tail| !tail.is_empty())
            || lookup(s).is_some()
            || OTHER_ENV.iter().any(|&(name, _, _)| name == s)
    }

    fn record_string_lit(
        code_before: &str,
        line: usize,
        lit: &str,
        in_test: bool,
        source: &mut Source,
    ) {
        let head = code_before
            .trim_end()
            .strip_suffix('(')
            .unwrap_or("")
            .trim_end();
        let access = if head.ends_with("env::var") || head.ends_with("env::var_os") {
            Access::Read
        } else if is_env_literal(lit) {
            let callee = head
                .rsplit(|c: char| !c.is_alphanumeric() && c != '_' && c != '!')
                .next();
            if matches!(callee, Some("env!" | "option_env!")) {
                Access::BuildMacro
            } else {
                Access::Literal
            }
        } else {
            return;
        };
        source.uses.push(EnvUse {
            line,
            name: lit.to_owned(),
            access,
            // A gated constant need not have a braced body.
            in_test: in_test || test_gate(code_before),
        });
    }

    fn check_use(reference: &EnvUse, rel: &Path, test_file: bool) -> Result<(), String> {
        let name = reference.name.as_str();
        let crate_name = rel.iter().next().unwrap().to_str().unwrap();
        let in_test = test_file || reference.in_test;
        if let Some(&(_, scope, crates)) = OTHER_ENV.iter().find(|&&(n, _, _)| n == name) {
            if !crates.contains(&crate_name) {
                return Err(format!("{scope:?} {name} belongs to {crates:?}"));
            }
            if (scope == Build) != (reference.access == Access::BuildMacro) {
                return Err(format!("{name} has the wrong compile-time or runtime scope"));
            }
            if matches!(scope, TestInput | TestChild) && !in_test {
                return Err(format!("{scope:?} {name} used outside a test"));
            }
            return Ok(());
        }
        if (reference.access == Access::Read && STANDARD_EXTERNAL_ENV_VARS.contains(&name))
            || (reference.access == Access::Literal && ALLOWED_NON_KNOB_PORT_LITERALS.contains(&name))
        {
            return Ok(());
        }
        let spec = lookup(name).ok_or_else(|| format!("unregistered environment name {name:?}"))?;
        // The manifest parser tests use registered names as sample keys.
        if reference.access == Access::Literal
            && in_test
            && rel == Path::new("port-manifest/src/manifest.rs")
        {
            return Ok(());
        }
        if !spec.crates.contains(&crate_name) {
            return Err(format!(
                "{} (via {name}) is missing {crate_name} in {:?}",
                spec.name, spec.crates
            ));
        }
        Ok(())
    }

    #[test]
    fn registry_invariants() {
        let root = workspace_root();
        let mut names = HashSet::new();
        let mut aliases = HashSet::new();
        let mut prev_name: Option<&str> = None;

        for spec in KNOBS {
            assert!(!spec.name.is_empty(), "empty knob name");
            assert!(
                !spec.description.trim().is_empty(),
                "empty description for {}",
                spec.name
            );
            assert!(!spec.crates.is_empty(), "empty crates for {}", spec.name);
            assert!(
                names.insert(spec.name),
                "duplicate canonical knob name: {}",
                spec.name
            );
            if let Some(prev) = prev_name {
                assert!(
                    prev < spec.name,
                    "KNOBS must be sorted by canonical name: {prev} >= {}",
                    spec.name
                );
            }
            prev_name = Some(spec.name);

            for &alias in spec.aliases {
                assert!(!alias.is_empty(), "empty alias on {}", spec.name);
                assert!(
                    aliases.insert(alias),
                    "duplicate alias {alias} (on {})",
                    spec.name
                );
            }
            for &crate_name in spec.crates {
                assert!(
                    root.join("crates").join(crate_name).is_dir(),
                    "knob {} references non-existent crate {crate_name}",
                    spec.name
                );
            }
        }

        for alias in &aliases {
            assert!(
                !names.contains(alias),
                "alias {alias} collides with a canonical knob name"
            );
        }
        let mut private = HashSet::new();
        for &(name, _, crates) in OTHER_ENV {
            assert!(private.insert(name), "duplicate environment name {name}");
            assert!(
                lookup_ignore_ascii_case(name).is_none(),
                "{name} is manifest-visible"
            );
            assert!(!STANDARD_EXTERNAL_ENV_VARS.contains(&name));
            assert!(!ALLOWED_NON_KNOB_PORT_LITERALS.contains(&name));
            assert!(
                !crates.is_empty() && crates.windows(2).all(|p| p[0] < p[1]),
                "{name}"
            );
        }
    }

    #[test]
    fn shader_settings_keep_build_and_harness_inputs_out_of_manifests() {
        let compiler = lookup("PORT_SHADER_COMPILER").unwrap();
        assert_eq!(
            compiler.kind,
            KnobType::Enum(&["msc", "native", "prefer-native"])
        );
        assert_eq!(compiler.default, "native");
        let gl = lookup("PORT_GL_PROGRAMMABLE").unwrap();
        assert_eq!(gl.kind, KnobType::Enum(&["0", "1"]));
        assert_eq!(gl.default, "0");
        for (name, kind) in [
            ("PORT_SHADER_TARGET", KnobType::String),
            ("PORT_SHADER_SELECTION", KnobType::Path),
            ("PORT_VULKAN_SHADER_STORE", KnobType::Path),
        ] {
            let spec = lookup(name).unwrap();
            assert_eq!(spec.kind, kind);
            assert_eq!(spec.default, "");
        }
        let manifest = GameManifest::parse(
            r#"[knobs]
                PORT_GL_PROGRAMMABLE = true
                PORT_VULKAN_SHADER_MODE = "cache-only"
                PORT_VULKAN_SHADER_STORE = "Vulkan Libraries"
                PORT_SHADER_BACKEND = "helper"
                PORT_SHADER_COMPILER = "prefer-native"
                PORT_SHADER_TARGET = "macos-27.0"
                PORT_SHADER_SELECTION = "approved recipes.txt"
            "#,
        );
        assert_eq!(manifest.knobs.len(), 7);
        assert_eq!(manifest.knobs["PORT_VULKAN_SHADER_STORE"], "Vulkan Libraries");
        for mode in ["mixed-msl-required", "direct-msl", "direct-msl-required", "capture", "cache-only"] {
            let mut settings = manifest.knobs.clone();
            settings.insert("PORT_VULKAN_SHADER_MODE".into(), mode.into());
            assert!(validate_manifest_knobs(&settings).is_empty());
        }
        assert_eq!(manifest.knobs["PORT_GL_PROGRAMMABLE"], "1");
        assert!(validate_manifest_knobs(&manifest.knobs).is_empty());
        assert_eq!(
            aot_key_hash_with(Some(&manifest.knobs)),
            aot_key_hash_with(None)
        );

        for &(name, _, _) in OTHER_ENV {
            let mut invalid = GameManifest::default();
            invalid.knobs.insert(name.into(), "1".into());
            let error = resolve_all_for_manifest(Some(&invalid)).unwrap_err();
            assert!(error.contains(name), "{error}");
        }
    }

    #[test]
    fn audit_rejects_leaked_test_inputs_and_runtime_build_overrides() {
        let src = r##"
            #[cfg(all(test, target_os = "macos"))]
            mod fixtures;
            #[cfg(test)]
            mod cases {
                fn read() { env::var_os(r#"PORT_NATIVE_DXIL_MANIFEST"#); }
                const BRACE: &str = "}";
            }
            // #[cfg(test)] mod fake {
            #[cfg(any(test, target_os = "macos"))]
            fn production() {
                key.starts_with("PORT_") || key.starts_with("AW2_");
                env::var("PORT_NATIVE_DXIL_MANIFEST");
                env::var("PORT_TEST_NATIVE_CHILD");
                env!("PORT_SHADER_BUILD");
                env::var_os("PORT_SHADER_BUILD");
                env::var("PORT_TEST_NOT_REGISTERED");
            }
            #[cfg(test)]
            const CHILD: &str = "PORT_TEST_NATIVE_CHILD";
        "##;
        let source = scan_rust_env_reads(src);
        assert_eq!(source.test_modules, ["fixtures"]);
        let file = Path::new("dxil-metal/src/consumer.rs");
        let [fixture, leaked_input, child, build, runtime, unknown, gated_const] =
            source.uses.as_slice()
        else {
            panic!("unexpected source references: {:?}", source.uses);
        };
        assert!(check_use(fixture, file, false).is_ok());
        assert!(check_use(leaked_input, file, false).is_err());
        assert!(check_use(child, file, false).is_err());
        assert!(check_use(child, file, true).is_ok());
        assert!(check_use(child, Path::new("pe-image/tests/case.rs"), true).is_err());
        assert!(check_use(build, file, false).is_ok());
        assert!(check_use(runtime, file, false).is_err());
        assert!(check_use(unknown, file, true).is_err());
        assert!(check_use(gated_const, file, false).is_ok());
    }

    #[test]
    fn every_env_read_in_crates_is_registered() {
        let crates_dir = workspace_root().join("crates");
        let mut files = Vec::new();
        collect_rs_files(&crates_dir, &mut files);
        files.sort();

        // Index gated modules before checking their files. Directory iteration
        // order need not put the declaring module before its children.
        let mut test_roots = HashSet::new();
        let mut sources = Vec::new();
        for file in &files {
            let rel = file.strip_prefix(&crates_dir).unwrap();
            if rel == Path::new("port-manifest/src/knobs.rs") {
                continue;
            }
            let src = std::fs::read_to_string(file)
                .unwrap_or_else(|e| panic!("reading {}: {e}", file.display()));
            let source = scan_rust_env_reads(&src);
            if !source.test_modules.is_empty() {
                let dir = match rel.file_stem().unwrap().to_str().unwrap() {
                    "lib" | "main" | "mod" => rel.parent().unwrap().to_owned(),
                    _ => rel.with_extension(""),
                };
                test_roots.extend(source.test_modules.iter().map(|name| dir.join(name)));
            }
            if !source.uses.is_empty() {
                sources.push((rel, source.uses));
            }
        }

        let mut violations = Vec::new();
        let mut seen = HashSet::new();
        for (rel, uses) in &sources {
            let crate_name = rel.iter().next().unwrap().to_str().unwrap();
            let test_file = rel.starts_with(Path::new(crate_name).join("tests"))
                || rel.with_extension("").ancestors().any(|p| test_roots.contains(p));
            for reference in uses {
                seen.insert((reference.name.as_str(), crate_name));
                if let Err(reason) = check_use(reference, rel, test_file) {
                    violations.push(format!("{}:{}: {reason}", rel.display(), reference.line));
                }
            }
        }
        for &(name, scope, crates) in OTHER_ENV {
            for &consumer in crates {
                if !seen.contains(&(name, consumer)) {
                    violations.push(format!("stale {scope:?} registration for {name} in {consumer}"));
                }
            }
        }
        assert!(
            violations.is_empty(),
            "found {} environment registry violation(s) across crates/. Update port-manifest/src/knobs.rs:\n{}",
            violations.len(),
            violations.join("\n")
        );
    }

    #[test]
    fn precedence_env_over_alias_over_manifest_over_default() {
        let spec = lookup("PORT_JIT_RAS").expect("PORT_JIT_RAS registered");
        let prev_p = std::env::var_os("PORT_JIT_RAS");
        let prev_a = std::env::var_os("AW2_JIT_RAS");

        std::env::remove_var("PORT_JIT_RAS");
        std::env::remove_var("AW2_JIT_RAS");

        // 1. Default when unset everywhere.
        let r0 = resolve_spec(spec, None);
        assert_eq!(r0.value, "1");
        assert_eq!(r0.source, KnobSource::Default);

        // 2. Manifest [knobs] overrides default (both canonical and legacy alias accepted).
        let mut mk = BTreeMap::new();
        mk.insert("AW2_JIT_RAS".to_string(), "false".to_string());
        let r1 = resolve_spec(spec, Some(&mk));
        assert_eq!(r1.value, "0");
        assert_eq!(r1.source, KnobSource::Manifest);

        // 3. Env alias overrides manifest [knobs].
        std::env::set_var("AW2_JIT_RAS", "1");
        let r2 = resolve_spec(spec, Some(&mk));
        assert_eq!(r2.value, "1");
        assert_eq!(r2.source, KnobSource::EnvAlias("AW2_JIT_RAS"));

        // 4. Canonical env overrides env alias and manifest [knobs].
        std::env::set_var("PORT_JIT_RAS", "0");
        let r3 = resolve_spec(spec, Some(&mk));
        assert_eq!(r3.value, "0");
        assert_eq!(r3.source, KnobSource::Env);

        match prev_p {
            Some(v) => std::env::set_var("PORT_JIT_RAS", v),
            None => std::env::remove_var("PORT_JIT_RAS"),
        }
        match prev_a {
            Some(v) => std::env::set_var("AW2_JIT_RAS", v),
            None => std::env::remove_var("AW2_JIT_RAS"),
        }
    }

    #[test]
    fn apply_manifest_and_aliases_mirrors_and_validates() {
        let prev_p = std::env::var_os("PORT_METALFX");
        let prev_a = std::env::var_os("AW2_METALFX");
        let prev_tp = std::env::var_os("PORT_METALFX_TEMPORAL");
        let prev_ta = std::env::var_os("AW2_METALFX_TEMPORAL");
        let prev_up = std::env::var_os("PORT_UPSCALER");
        let prev_ras_p = std::env::var_os("PORT_JIT_RAS");
        let prev_ras_a = std::env::var_os("AW2_JIT_RAS");

        std::env::remove_var("PORT_METALFX");
        std::env::remove_var("AW2_METALFX");
        std::env::remove_var("PORT_METALFX_TEMPORAL");
        std::env::remove_var("AW2_METALFX_TEMPORAL");
        std::env::remove_var("PORT_UPSCALER");
        std::env::set_var("PORT_JIT_RAS", "0");
        std::env::remove_var("AW2_JIT_RAS");

        let mut manifest = GameManifest::default();
        manifest.knobs.insert("PORT_METALFX".to_string(), "false".to_string());
        manifest.knobs.insert("PORT_JIT_RAS".to_string(), "1".to_string());

        let resolved = apply_manifest_and_aliases(Some(&manifest)).expect("valid manifest knobs");

        // Manifest value normalized to "0" and mirrored to both canonical and alias.
        assert_eq!(std::env::var("PORT_METALFX").as_deref(), Ok("0"));
        assert_eq!(std::env::var("AW2_METALFX").as_deref(), Ok("0"));
        assert_eq!(std::env::var("PORT_METALFX_TEMPORAL").as_deref(), Ok("0"));
        assert_eq!(std::env::var("AW2_METALFX_TEMPORAL").as_deref(), Ok("0"));
        // Env value beat manifest ("0" vs "1") and mirrored to legacy alias.
        assert_eq!(std::env::var("PORT_JIT_RAS").as_deref(), Ok("0"));
        assert_eq!(std::env::var("AW2_JIT_RAS").as_deref(), Ok("0"));

        let mfx = resolved.iter().find(|r| r.spec.name == "PORT_METALFX").unwrap();
        assert_eq!(mfx.source, KnobSource::Manifest);
        let ras = resolved.iter().find(|r| r.spec.name == "PORT_JIT_RAS").unwrap();
        assert_eq!(ras.source, KnobSource::Env);

        // Unknown knob fails loudly.
        let mut bad = GameManifest::default();
        bad.knobs.insert("PORT_NOT_A_REAL_KNOB".to_string(), "1".to_string());
        let err = apply_manifest_and_aliases(Some(&bad)).unwrap_err();
        assert!(err.contains("PORT_NOT_A_REAL_KNOB"));

        // Restore env & active manifest state.
        if let Ok(mut g) = ACTIVE_MANIFEST_KNOBS.write() {
            *g = None;
        }
        for (k, prev) in [
            ("PORT_METALFX", prev_p),
            ("AW2_METALFX", prev_a),
            ("PORT_METALFX_TEMPORAL", prev_tp),
            ("AW2_METALFX_TEMPORAL", prev_ta),
            ("PORT_UPSCALER", prev_up),
            ("PORT_JIT_RAS", prev_ras_p),
            ("AW2_JIT_RAS", prev_ras_a),
        ] {
            match prev {
                Some(v) => std::env::set_var(k, v),
                None => std::env::remove_var(k),
            }
        }
    }

    #[test]
    fn aot_key_hash_tracks_only_aot_affecting_knobs() {
        let base = aot_key_hash_with(None);

        let mut non_aot = BTreeMap::new();
        non_aot.insert("PORT_VRAM_MB".to_string(), "16384".to_string());
        assert_eq!(
            aot_key_hash_with(Some(&non_aot)),
            base,
            "non-AOT knob must not change aot_key_hash"
        );

        let mut aot_override = BTreeMap::new();
        aot_override.insert("PORT_JIT_THUNK_ELIDE".to_string(), "2".to_string());
        assert_ne!(
            aot_key_hash_with(Some(&aot_override)),
            base,
            "AOT-affecting knob must change aot_key_hash"
        );

        // Alias in manifest produces the exact same hash as canonical name.
        let mut aot_alias = BTreeMap::new();
        aot_alias.insert("AW2_JIT_THUNK_ELIDE".to_string(), "2".to_string());
        assert_eq!(
            aot_key_hash_with(Some(&aot_override)),
            aot_key_hash_with(Some(&aot_alias))
        );
    }

    #[test]
    fn table_and_json_formatters_include_all_knobs() {
        let resolved = resolve_all(None);
        let table = format_table(&resolved, None);
        assert!(table.contains("PORT_AOT"));
        assert!(table.contains("PORT_METALFX"));

        let json = format_json(&resolved, Some(Path::new("games/overwatch/game.toml")), 0x1234);
        assert!(json.starts_with("{\n"));
        assert!(json.contains("\"aot_key_hash\": \"0x0000000000001234\""));
        assert!(json.contains("\"name\": \"PORT_AOT\""));
        assert!(json.contains("\"aliases\": [\"AW2_DLL_AOT\"]"));
        assert!(json.ends_with("}\n"));

        // Verify all registered AOT-key knobs exist.
        let aot_names: BTreeSet<&str> = KNOBS
            .iter()
            .filter(|k| k.affects_aot_key)
            .map(|k| k.name)
            .collect();
        assert!(aot_names.contains("PORT_JIT_RAS"));
        assert!(aot_names.contains("PORT_JIT_TSO"));
        assert!(aot_names.contains("PORT_AOT_PROBE"));
        assert!(aot_names.contains("PORT_AOT_OPT"));
        assert!(!aot_names.contains("PORT_AOT_REPLAY_REPORT"));
        assert!(aot_names.contains("PORT_JIT_OPT"));
        assert!(!aot_names.contains("PORT_INTERP_ARM64"));
        assert!(!aot_names.contains("PORT_INTERP_HW_TSO"));
        assert!(!aot_names.contains("PORT_INTERP_LOOPS"));
        assert!(!aot_names.contains("PORT_INTERP_LOOP_STATS"));
    }

    #[test]
    fn apply_manifest_propagates_cpu_section_with_env_and_knobs_precedence() {
        let prev_mode = std::env::var_os("PORT_CPU_MODE");
        let prev_max = std::env::var_os("PORT_CPU_MAX_CORES");

        std::env::remove_var("PORT_CPU_MODE");
        std::env::remove_var("PORT_CPU_MAX_CORES");

        // 1. [cpu] populates PORT_CPU_MODE and PORT_CPU_MAX_CORES from manifest.
        let m_cpu = GameManifest::parse("[cpu]\nmode = \"p_cores\"\nmax_cores = 12\n");
        let resolved = apply_manifest_and_aliases(Some(&m_cpu)).expect("apply [cpu] manifest");
        assert_eq!(std::env::var("PORT_CPU_MODE").as_deref(), Ok("p_cores"));
        assert_eq!(std::env::var("PORT_CPU_MAX_CORES").as_deref(), Ok("12"));
        let r_mode = resolved.iter().find(|r| r.spec.name == "PORT_CPU_MODE").unwrap();
        assert_eq!(r_mode.source, KnobSource::Manifest);
        let r_max = resolved.iter().find(|r| r.spec.name == "PORT_CPU_MAX_CORES").unwrap();
        assert_eq!(r_max.source, KnobSource::Manifest);

        // 2. [knobs] overrides [cpu] within the same manifest.
        std::env::remove_var("PORT_CPU_MODE");
        std::env::remove_var("PORT_CPU_MAX_CORES");
        let m_override = GameManifest::parse(
            "[cpu]\nmode = \"p_cores\"\nmax_cores = 12\n[knobs]\nPORT_CPU_MODE = \"cap\"\nPORT_CPU_MAX_CORES = 8\n",
        );
        let _ = apply_manifest_and_aliases(Some(&m_override)).expect("apply [knobs] over [cpu]");
        assert_eq!(std::env::var("PORT_CPU_MODE").as_deref(), Ok("cap"));
        assert_eq!(std::env::var("PORT_CPU_MAX_CORES").as_deref(), Ok("8"));

        // 3. Process env overrides both [knobs] and [cpu].
        std::env::set_var("PORT_CPU_MODE", "all");
        let resolved_env = apply_manifest_and_aliases(Some(&m_cpu)).expect("env over manifest");
        let r_env = resolved_env.iter().find(|r| r.spec.name == "PORT_CPU_MODE").unwrap();
        assert_eq!(r_env.source, KnobSource::Env);
        assert_eq!(r_env.value, "all");

        if let Ok(mut g) = ACTIVE_MANIFEST_KNOBS.write() {
            *g = None;
        }
        match prev_mode {
            Some(v) => std::env::set_var("PORT_CPU_MODE", v),
            None => std::env::remove_var("PORT_CPU_MODE"),
        }
        match prev_max {
            Some(v) => std::env::set_var("PORT_CPU_MAX_CORES", v),
            None => std::env::remove_var("PORT_CPU_MAX_CORES"),
        }
    }

    #[test]
    fn sensitive_knobs_are_redacted_in_table_and_json() {
        let prev = std::env::var_os("PORT_STEAM_API_KEY");
        let sentinel = "SUPER_SECRET_STEAM_API_KEY_98765";
        std::env::set_var("PORT_STEAM_API_KEY", sentinel);

        let resolved = resolve_all(None);
        let table = format_table(&resolved, None);
        let json = format_json(&resolved, None, 0);

        match prev {
            Some(v) => std::env::set_var("PORT_STEAM_API_KEY", v),
            None => std::env::remove_var("PORT_STEAM_API_KEY"),
        }

        assert!(is_sensitive_knob_name("PORT_STEAM_API_KEY"));
        assert!(!table.contains(sentinel), "table leaked sensitive knob value");
        assert!(!json.contains(sentinel), "json leaked sensitive knob value");
        assert!(table.contains("<redacted>"));
        assert!(json.contains("\"value\": \"<redacted>\""));
    }

    #[test]
    fn volatile_meta_knob_defaults_off_and_affects_aot_key() {
        let prev = std::env::var_os("PORT_JIT_VOLATILE_META");
        std::env::remove_var("PORT_JIT_VOLATILE_META");

        let spec = lookup("PORT_JIT_VOLATILE_META").expect("PORT_JIT_VOLATILE_META registered");
        assert_eq!(spec.default, "0");
        assert!(spec.affects_aot_key);
        let resolved = resolve_spec(spec, None);
        assert_eq!(resolved.value, "0");
        assert_eq!(resolved.source, KnobSource::Default);

        let base_hash = aot_key_hash_with(None);
        let mut opt_in = BTreeMap::new();
        opt_in.insert("PORT_JIT_VOLATILE_META".to_string(), "1".to_string());
        assert_ne!(
            aot_key_hash_with(Some(&opt_in)),
            base_hash,
            "PORT_JIT_VOLATILE_META=1 must produce a distinct AOT key hash from default-off"
        );

        match prev {
            Some(v) => std::env::set_var("PORT_JIT_VOLATILE_META", v),
            None => std::env::remove_var("PORT_JIT_VOLATILE_META"),
        }
    }

    #[test]
    fn upscaler_mode_resolution_precedence_and_legacy_compat() {
        let m_runtime_off = GameManifest::parse("[runtime]\nupscaler = \"off\"\n");
        let m_knobs_spatial = GameManifest::parse(
            "[runtime]\nupscaler = \"off\"\n[knobs]\nPORT_UPSCALER = \"spatial\"\n",
        );
        let m_knobs_legacy = GameManifest::parse(
            "[runtime]\nupscaler = \"temporal\"\n[knobs]\nPORT_METALFX_TEMPORAL = false\n",
        );

        // Default stays temporal.
        assert_eq!(
            resolve_upscaler_mode_from_inputs(None, None, None, None, None).unwrap(),
            UpscalerMode::Temporal
        );
        // [runtime] upscaler applies when unset in env / [knobs].
        assert_eq!(
            resolve_upscaler_mode_from_inputs(None, None, None, None, Some(&m_runtime_off))
                .unwrap(),
            UpscalerMode::Off
        );
        // [knobs] PORT_UPSCALER and legacy PORT_METALFX* override [runtime] upscaler.
        assert_eq!(
            resolve_upscaler_mode_from_inputs(None, None, None, None, Some(&m_knobs_spatial))
                .unwrap(),
            UpscalerMode::Spatial
        );
        assert_eq!(
            resolve_upscaler_mode_from_inputs(None, None, None, None, Some(&m_knobs_legacy))
                .unwrap(),
            UpscalerMode::Spatial
        );
        // Legacy process env PORT_METALFX / PORT_METALFX_TEMPORAL override manifest.
        assert_eq!(
            resolve_upscaler_mode_from_inputs(None, None, Some("0"), None, Some(&m_knobs_spatial))
                .unwrap(),
            UpscalerMode::Off
        );
        assert_eq!(
            resolve_upscaler_mode_from_inputs(None, None, Some("1"), Some("0"), Some(&m_runtime_off))
                .unwrap(),
            UpscalerMode::Spatial
        );
        assert_eq!(
            resolve_upscaler_mode_from_inputs(None, None, Some("1"), Some("1"), Some(&m_runtime_off))
                .unwrap(),
            UpscalerMode::Temporal
        );
        // Process env PORT_UPSCALER overrides legacy env and manifest.
        assert_eq!(
            resolve_upscaler_mode_from_inputs(
                None,
                Some("spatial"),
                Some("0"),
                Some("0"),
                Some(&m_runtime_off)
            )
            .unwrap(),
            UpscalerMode::Spatial
        );
        // CLI --upscaler overrides everything.
        assert_eq!(
            resolve_upscaler_mode_from_inputs(
                Some(UpscalerMode::Temporal),
                Some("off"),
                Some("0"),
                Some("0"),
                Some(&m_runtime_off)
            )
            .unwrap(),
            UpscalerMode::Temporal
        );
        // Invalid PORT_UPSCALER fails loudly.
        assert!(
            resolve_upscaler_mode_from_inputs(None, Some("bogus"), None, None, None).is_err()
        );
    }

    #[test]
    fn apply_manifest_propagates_upscaler_with_env_precedence() {
        let keys = [
            "PORT_UPSCALER",
            "PORT_METALFX",
            "AW2_METALFX",
            "PORT_METALFX_TEMPORAL",
            "AW2_METALFX_TEMPORAL",
        ];
        let saved: Vec<(&str, Option<std::ffi::OsString>)> =
            keys.iter().map(|&k| (k, std::env::var_os(k))).collect();
        let clear = || {
            for k in keys {
                std::env::remove_var(k);
            }
        };

        // 1. [runtime] upscaler = "spatial" sets PORT_UPSCALER=spatial, PORT_METALFX=1, PORT_METALFX_TEMPORAL=0.
        clear();
        let m_spatial = GameManifest::parse("[runtime]\nupscaler = \"spatial\"\n");
        let resolved = apply_manifest_and_aliases(Some(&m_spatial)).expect("apply spatial");
        assert_eq!(std::env::var("PORT_UPSCALER").as_deref(), Ok("spatial"));
        assert_eq!(std::env::var("PORT_METALFX").as_deref(), Ok("1"));
        assert_eq!(std::env::var("PORT_METALFX_TEMPORAL").as_deref(), Ok("0"));
        assert_eq!(std::env::var("AW2_METALFX_TEMPORAL").as_deref(), Ok("0"));
        let r = resolved.iter().find(|r| r.spec.name == "PORT_UPSCALER").unwrap();
        assert_eq!(r.source, KnobSource::Manifest);
        assert_eq!(r.value, "spatial");

        // 2. [runtime] upscaler = "off" disables both MetalFX knobs.
        clear();
        let m_off = GameManifest::parse("[runtime]\nupscaler = \"off\"\n");
        let _ = apply_manifest_and_aliases(Some(&m_off)).expect("apply off");
        assert_eq!(std::env::var("PORT_UPSCALER").as_deref(), Ok("off"));
        assert_eq!(std::env::var("PORT_METALFX").as_deref(), Ok("0"));
        assert_eq!(std::env::var("AW2_METALFX").as_deref(), Ok("0"));
        assert_eq!(std::env::var("PORT_METALFX_TEMPORAL").as_deref(), Ok("0"));

        // 3. Process-env legacy PORT_METALFX=0 is NOT clobbered by manifest [runtime] upscaler = "temporal".
        clear();
        std::env::set_var("PORT_METALFX", "0");
        let m_temporal = GameManifest::parse("[runtime]\nupscaler = \"temporal\"\n");
        let _ = apply_manifest_and_aliases(Some(&m_temporal)).expect("env beats manifest");
        assert_eq!(std::env::var("PORT_METALFX").as_deref(), Ok("0"));
        assert_eq!(std::env::var("AW2_METALFX").as_deref(), Ok("0"));
        assert!(std::env::var_os("PORT_UPSCALER").is_none());

        // 4. Default manifest leaves all upscaler env vars untouched.
        clear();
        let m_default = GameManifest::default();
        let _ = apply_manifest_and_aliases(Some(&m_default)).expect("default");
        for k in keys {
            assert!(std::env::var_os(k).is_none(), "{k} should remain unset by default");
        }

        if let Ok(mut g) = ACTIVE_MANIFEST_KNOBS.write() {
            *g = None;
        }
        for (k, v) in saved {
            match v {
                Some(val) => std::env::set_var(k, val),
                None => std::env::remove_var(k),
            }
        }
    }

    #[test]
    fn resolve_all_for_manifest_reconciles_upscaler_and_legacy_knobs() {
        let keys = [
            "PORT_UPSCALER",
            "PORT_METALFX",
            "AW2_METALFX",
            "PORT_METALFX_TEMPORAL",
            "AW2_METALFX_TEMPORAL",
        ];
        let saved: Vec<(&str, Option<std::ffi::OsString>)> =
            keys.iter().map(|&k| (k, std::env::var_os(k))).collect();
        let clear = || {
            for k in keys {
                std::env::remove_var(k);
            }
        };
        let get = |resolved: &[ResolvedKnob], name: &str| -> (String, KnobSource) {
            let e = resolved.iter().find(|r| r.spec.name == name).unwrap();
            (e.value.clone(), e.source.clone())
        };

        // 1. Default: all three report default temporal/enabled.
        clear();
        let r = resolve_all_for_manifest(None).unwrap();
        assert_eq!(get(&r, "PORT_UPSCALER"), ("temporal".into(), KnobSource::Default));
        assert_eq!(get(&r, "PORT_METALFX"), ("1".into(), KnobSource::Default));
        assert_eq!(get(&r, "PORT_METALFX_TEMPORAL"), ("1".into(), KnobSource::Default));

        // 2. PORT_UPSCALER=off reconciles PORT_METALFX=0 and PORT_METALFX_TEMPORAL=0 without mutating env.
        clear();
        std::env::set_var("PORT_UPSCALER", "off");
        let r = resolve_all_for_manifest(None).unwrap();
        assert_eq!(get(&r, "PORT_UPSCALER"), ("off".into(), KnobSource::Env));
        assert_eq!(get(&r, "PORT_METALFX"), ("0".into(), KnobSource::Env));
        assert_eq!(get(&r, "PORT_METALFX_TEMPORAL"), ("0".into(), KnobSource::Env));
        assert!(std::env::var_os("PORT_METALFX").is_none());
        assert!(std::env::var_os("PORT_METALFX_TEMPORAL").is_none());

        // 3. PORT_UPSCALER=spatial overrides legacy PORT_METALFX=0 in env.
        clear();
        std::env::set_var("PORT_UPSCALER", "spatial");
        std::env::set_var("PORT_METALFX", "0");
        let r = resolve_all_for_manifest(None).unwrap();
        assert_eq!(get(&r, "PORT_UPSCALER"), ("spatial".into(), KnobSource::Env));
        assert_eq!(get(&r, "PORT_METALFX"), ("1".into(), KnobSource::Env));
        assert_eq!(get(&r, "PORT_METALFX_TEMPORAL"), ("0".into(), KnobSource::Env));

        // 4. Manifest [runtime] upscaler = "off" reconciles all three as Manifest.
        clear();
        let m_off = GameManifest::parse("[runtime]\nupscaler = \"off\"\n");
        let r = resolve_all_for_manifest(Some(&m_off)).unwrap();
        assert_eq!(get(&r, "PORT_UPSCALER"), ("off".into(), KnobSource::Manifest));
        assert_eq!(get(&r, "PORT_METALFX"), ("0".into(), KnobSource::Manifest));
        assert_eq!(get(&r, "PORT_METALFX_TEMPORAL"), ("0".into(), KnobSource::Manifest));

        // 5. Manifest [runtime] upscaler = "spatial" reconciles PORT_METALFX=1 and PORT_METALFX_TEMPORAL=0.
        clear();
        let m_spatial = GameManifest::parse("[runtime]\nupscaler = \"spatial\"\n");
        let r = resolve_all_for_manifest(Some(&m_spatial)).unwrap();
        assert_eq!(get(&r, "PORT_UPSCALER"), ("spatial".into(), KnobSource::Manifest));
        assert_eq!(get(&r, "PORT_METALFX"), ("1".into(), KnobSource::Manifest));
        assert_eq!(get(&r, "PORT_METALFX_TEMPORAL"), ("0".into(), KnobSource::Manifest));

        // 6. Legacy PORT_METALFX=0 overrides manifest [runtime] upscaler = "temporal" and reconciles PORT_UPSCALER=off.
        clear();
        std::env::set_var("PORT_METALFX", "0");
        let m_temporal = GameManifest::parse("[runtime]\nupscaler = \"temporal\"\n");
        let r = resolve_all_for_manifest(Some(&m_temporal)).unwrap();
        assert_eq!(get(&r, "PORT_UPSCALER"), ("off".into(), KnobSource::Env));
        assert_eq!(get(&r, "PORT_METALFX"), ("0".into(), KnobSource::Env));
        assert_eq!(get(&r, "PORT_METALFX_TEMPORAL"), ("0".into(), KnobSource::Env));

        // 7. Legacy AW2_METALFX=0 alias reconciles PORT_UPSCALER=off with EnvAlias source.
        clear();
        std::env::set_var("AW2_METALFX", "0");
        let r = resolve_all_for_manifest(None).unwrap();
        assert_eq!(
            get(&r, "PORT_UPSCALER"),
            ("off".into(), KnobSource::EnvAlias("AW2_METALFX"))
        );
        assert_eq!(
            get(&r, "PORT_METALFX"),
            ("0".into(), KnobSource::EnvAlias("AW2_METALFX"))
        );
        assert_eq!(
            get(&r, "PORT_METALFX_TEMPORAL"),
            ("0".into(), KnobSource::EnvAlias("AW2_METALFX"))
        );

        // 8. Legacy PORT_METALFX_TEMPORAL=0 reconciles PORT_UPSCALER=spatial.
        clear();
        std::env::set_var("PORT_METALFX_TEMPORAL", "0");
        let r = resolve_all_for_manifest(None).unwrap();
        assert_eq!(get(&r, "PORT_UPSCALER"), ("spatial".into(), KnobSource::Env));
        assert_eq!(get(&r, "PORT_METALFX"), ("1".into(), KnobSource::Default));
        assert_eq!(get(&r, "PORT_METALFX_TEMPORAL"), ("0".into(), KnobSource::Env));

        // 9. Invalid PORT_UPSCALER fails loudly.
        clear();
        std::env::set_var("PORT_UPSCALER", "bogus");
        assert!(resolve_all_for_manifest(None).is_err());

        for (k, v) in saved {
            match v {
                Some(val) => std::env::set_var(k, val),
                None => std::env::remove_var(k),
            }
        }
    }

    #[test]
    fn games_manifests_parse_cleanly_and_enforce_universal_rules() {
        let root = workspace_root();
        let games_dir = root.join("games");
        let mut checked = 0usize;
        for entry in std::fs::read_dir(&games_dir).expect("read games/") {
            let entry = entry.unwrap();
            let dir_name = entry.file_name().to_string_lossy().into_owned();
            let manifest_path = entry.path().join("game.toml");
            if !manifest_path.is_file() {
                continue;
            }
            let raw = std::fs::read_to_string(&manifest_path)
                .unwrap_or_else(|e| panic!("read {}: {e}", manifest_path.display()));
            let m = GameManifest::parse(&raw);
            if dir_name != "_template" {
                assert_eq!(
                    m.id.as_deref(),
                    Some(dir_name.as_str()),
                    "{}: [app].id ({:?}) must match directory name {:?}",
                    manifest_path.display(),
                    m.id,
                    dir_name
                );
                assert!(
                    m.exe.as_deref().is_some_and(|e| !e.is_empty()),
                    "{}: [app].exe must be non-empty",
                    manifest_path.display()
                );
                if dir_name != "alan-wake-2" {
                    assert_ne!(
                        m.legacy_remedy_migration,
                        Some(true),
                        "{}: legacy_remedy_migration must be false outside games/alan-wake-2/",
                        manifest_path.display()
                    );
                }
            }
            let errs = validate_manifest_knobs(&m.knobs);
            assert!(
                errs.is_empty(),
                "{}: invalid [knobs]: {}",
                manifest_path.display(),
                errs.join("; ")
            );
            checked += 1;
        }
        assert!(checked >= 3, "expected at least 3 game.toml manifests, found {checked}");
    }

    #[test]
    fn default_builtin_overrides_never_stub_decompressors_or_physx() {
        for &dll in crate::dll_map::DEFAULT_BUILTIN_OVERRIDES {
            let lc = dll.to_ascii_lowercase();
            assert!(
                !lc.starts_with("oo2core")
                    && !lc.starts_with("zstd")
                    && !lc.starts_with("libzstd")
                    && !lc.starts_with("physx")
                    && lc != "nrd.dll",
                "DEFAULT_BUILTIN_OVERRIDES must not override proprietary decompressor/PhysX/NRD DLL: {dll}"
            );
        }
    }

    #[test]
    fn d3d12_opts_defaults_match_knobs_and_barrier_shortcuts_default_off() {
        // Engine-specific barrier shortcuts and experimental Metal 4.1 flags must stay OFF by default.
        for must_be_off in [
            "PORT_IB_BINDLESS_WAR",
            "PORT_BARRIER_UAV0_KEEP",
            "PORT_BARRIER_TIGHT_V2",
            "PORT_LIST_BARRIER_TIGHT",
            "PORT_PS_TO_CS_HK_OVERLAP",
            "PORT_DESC_TABLE_CS_FAST",
        ] {
            let spec = lookup(must_be_off)
                .unwrap_or_else(|| panic!("expected knob {must_be_off} to be registered"));
            assert_eq!(
                spec.default, "0",
                "{must_be_off} must stay OFF (\"0\") by default"
            );
        }
        for spec in KNOBS {
            if spec.name.starts_with("PORT_METAL41")
                && !matches!(
                    spec.name,
                    "PORT_METAL41_BLOCK_READ" | "PORT_METAL41_METALFX_OFFSETS"
                )
            {
                assert!(
                    matches!(spec.default, "0" | ""),
                    "experimental Metal 4.1 knob {} must default OFF, got {:?}",
                    spec.name,
                    spec.default
                );
            }
        }

        // Every opt_default_*! / pso_default_*! macro in d3d12-metal must match KNOBS default.
        let root = workspace_root();
        let macros = [
            ("opt_default_on!(", "1"),
            ("opt_dual_default_on!(", "1"),
            ("pso_default_on_opt!(", "1"),
            ("opt_default_off_nonzero!(", "0"),
            ("opt_default_off!(", "0"),
            ("opt_dual_default_off!(", "0"),
            ("pso_default_off_opt!(", "0"),
        ];
        let mut checked = 0usize;
        for rel in [
            "crates/d3d12-metal/src/metal/cmdlist/opts.rs",
            "crates/d3d12-metal/src/metal/pipeline/opts.rs",
        ] {
            let src = std::fs::read_to_string(root.join(rel))
                .unwrap_or_else(|e| panic!("read {rel}: {e}"));
            for (pat, expected_default) in macros {
                let mut rest = src.as_str();
                while let Some(pos) = rest.find(pat) {
                    let after = &rest[pos + pat.len()..];
                    let Some(end) = after.find(");") else {
                        break;
                    };
                    let body = &after[..end];
                    // Extract double-quoted env-var literals inside the macro call.
                    let mut b = body;
                    while let Some(q1) = b.find('"') {
                        let rem = &b[q1 + 1..];
                        let Some(q2) = rem.find('"') else {
                            break;
                        };
                        let lit = &rem[..q2];
                        b = &rem[q2 + 1..];
                        if lit.starts_with("PORT_") || lit.starts_with("AW2_") {
                            let spec = lookup(lit).unwrap_or_else(|| {
                                panic!("{rel}: {pat}{lit}) is not registered in knobs.rs")
                            });
                            assert_eq!(
                                spec.default, expected_default,
                                "{rel}: {pat}{lit}) code default {expected_default:?} != knobs.rs default {:?}",
                                spec.default
                            );
                            checked += 1;
                        }
                    }
                    rest = &after[end + 2..];
                }
            }
        }
        assert!(checked >= 50, "expected >=50 d3d12 opts macro checks, got {checked}");
    }

    #[test]
    fn ios_bridging_header_matches_ios_host_exports_and_aot_version() {
        let root = workspace_root();
        let host_src = std::fs::read_to_string(root.join("crates/port-loader/src/ios_host.rs"))
            .expect("read ios_host.rs");
        let header_src =
            std::fs::read_to_string(root.join("ios/PortHost/PortHost-Bridging-Header.h"))
                .expect("read PortHost-Bridging-Header.h");
        let exec_mem_src = std::fs::read_to_string(root.join("crates/x86-runtime/src/emu/exec_mem.rs"))
            .expect("read exec_mem.rs");

        // Every #[no_mangle] extern "C" fn in ios_host.rs must be declared in PortHost-Bridging-Header.h.
        let mut exports = Vec::new();
        let mut saw_no_mangle = false;
        for line in host_src.lines() {
            let t = line.trim();
            if t == "#[no_mangle]" {
                saw_no_mangle = true;
                continue;
            }
            if saw_no_mangle {
                if let Some(rest) = t
                    .strip_prefix("pub unsafe extern \"C\" fn ")
                    .or_else(|| t.strip_prefix("pub extern \"C\" fn "))
                {
                    let sym: String = rest
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                        .collect();
                    if !sym.is_empty() {
                        exports.push(sym);
                    }
                }
                if !t.starts_with("#[") && !t.starts_with("//") && !t.is_empty() {
                    saw_no_mangle = false;
                }
            }
        }
        assert!(
            exports.len() >= 10,
            "expected >=10 C ABI exports in ios_host.rs, found {:?}",
            exports
        );
        for sym in &exports {
            assert!(
                header_src.contains(&format!("{sym}(")),
                "ios_host.rs export `{sym}` is missing from ios/PortHost/PortHost-Bridging-Header.h"
            );
        }

        // STATIC_AOT_DESC_VERSION in exec_mem.rs must match PortHost-Bridging-Header.h.
        let rust_ver = exec_mem_src
            .lines()
            .find_map(|l| {
                l.trim()
                    .strip_prefix("pub const STATIC_AOT_DESC_VERSION: u32 = ")
                    .and_then(|r| r.strip_suffix(';'))
                    .and_then(|v| v.trim().parse::<u32>().ok())
            })
            .expect("find STATIC_AOT_DESC_VERSION in exec_mem.rs");
        assert!(
            header_src.contains(&format!("STATIC_AOT_DESC_VERSION = {rust_ver}u")),
            "PortHost-Bridging-Header.h STATIC_AOT_DESC_VERSION out of sync with exec_mem.rs ({rust_ver})"
        );
    }
}
