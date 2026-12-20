//! Declarative per-game target manifest (`game.toml`) parser, serializer, and discovery helpers.
//!
//! Zero external TOML crate dependencies so `port-manifest` stays lean and builds
//! identically for macOS, iOS, iOS Simulator, and Rosetta targets.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::dll_map::{DllRoute, DllRoutingTable};

/// Version and routing override for one middleware family in `game.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MiddlewareSelection {
    pub version: Option<String>,
    pub mode: Option<DllRoute>,
}

/// Guest CPU topology selection mode in `game.toml` (`[cpu] mode = ...`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CpuMode {
    /// Expose all host logical cores (P + E).
    All,
    /// Expose only performance (P) cores on hybrid Apple Silicon hosts.
    PCores,
    /// Cap guest logical cores to `max_cores` (or host P-cores if `max_cores` is unset).
    Cap,
}

impl CpuMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "all" => Some(Self::All),
            "p_cores" | "p-cores" | "pcores" => Some(Self::PCores),
            "cap" => Some(Self::Cap),
            _ => None,
        }
    }

    pub fn to_toml_value(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::PCores => "p_cores",
            Self::Cap => "cap",
        }
    }
}

/// Optional `[cpu]` topology settings in `game.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CpuManifestConfig {
    pub mode: Option<CpuMode>,
    pub max_cores: Option<u32>,
}

/// MetalFX upscaler execution mode (`[runtime] upscaler`, `--upscaler`, `PORT_UPSCALER`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum UpscalerMode {
    /// Default: MetalFX temporal upscaling (`MTL4FXTemporalScaler`) when depth + motion
    /// vectors are supplied, falling back to spatial MetalFX or bilinear compute otherwise.
    #[default]
    Temporal,
    /// Disable temporal MetalFX; use `MTL4FXSpatialScaler` when scaling up (`render < output`)
    /// and a 1:1 hardware blit copy (or format-converting compute copy) at native resolution.
    Spatial,
    /// Disable MetalFX completely (neither temporal nor spatial); use a 1:1 hardware blit copy
    /// for matching formats or the bilinear compute shader (`port_upscale_2d_f`).
    Off,
}

impl UpscalerMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "temporal" => Some(Self::Temporal),
            "spatial" => Some(Self::Spatial),
            "off" => Some(Self::Off),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Temporal => "temporal",
            Self::Spatial => "spatial",
            Self::Off => "off",
        }
    }

    pub const fn to_toml_value(self) -> &'static str {
        self.as_str()
    }

    /// True when MetalFX spatial scaling (`PORT_METALFX`) is permitted.
    pub const fn metalfx_enabled(self) -> bool {
        !matches!(self, Self::Off)
    }

    /// True when MetalFX temporal scaling (`PORT_METALFX_TEMPORAL`) is permitted.
    pub const fn temporal_enabled(self) -> bool {
        matches!(self, Self::Temporal)
    }

    /// Derive a mode from legacy `(PORT_METALFX, PORT_METALFX_TEMPORAL)` boolean flags.
    pub const fn from_legacy_flags(metalfx: bool, temporal: bool) -> Self {
        if !metalfx {
            Self::Off
        } else if !temporal {
            Self::Spatial
        } else {
            Self::Temporal
        }
    }
}

impl std::fmt::Display for UpscalerMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Optional `[storage]` optimization settings in `game.toml`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StorageManifestConfig {
    pub keep_dlls: Vec<String>,
    pub archive_repacker: Option<String>,
    pub archive_dir: Option<String>,
}

/// Per-parameter normalization required when forwarding a Win64 integer/pointer
/// register slot to the host Apple ARM64 / System V C ABI.
///
/// Windows x64 callers may leave upper register bits unspecified for narrow integer
/// parameters (`i8`/`u8`/`i16`/`u16`/`bool`), whereas Apple's ARM64 C ABI requires
/// the caller to extend narrow parameters to 32 bits.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum NativeIntNorm {
    /// 32-bit/64-bit integer or pointer — forwarded verbatim.
    #[default]
    Wide,
    /// `u8` / `uint8_t` — zero-extended from low 8 bits.
    ZeroExt8,
    /// `i8` / `int8_t` — sign-extended from low 8 bits.
    SignExt8,
    /// `u16` / `uint16_t` — zero-extended from low 16 bits.
    ZeroExt16,
    /// `i16` / `int16_t` — sign-extended from low 16 bits.
    SignExt16,
    /// C `bool` / `_Bool` — low byte normalized to `0` or `1`.
    Bool,
}

impl NativeIntNorm {
    /// Normalize a raw 64-bit Win64 argument slot before invoking the native C callee.
    #[inline]
    pub const fn normalize(self, raw: u64) -> u64 {
        match self {
            Self::Wide => raw,
            Self::ZeroExt8 => (raw as u8) as u64,
            Self::SignExt8 => (raw as i8) as i64 as u64,
            Self::ZeroExt16 => (raw as u16) as u64,
            Self::SignExt16 => (raw as i16) as i64 as u64,
            Self::Bool => ((raw as u8) != 0) as u64,
        }
    }

    pub const fn type_name(self) -> &'static str {
        match self {
            Self::Wide => "u64",
            Self::ZeroExt8 => "u8",
            Self::SignExt8 => "i8",
            Self::ZeroExt16 => "u16",
            Self::SignExt16 => "i16",
            Self::Bool => "bool",
        }
    }
}

/// Calling-convention contract for a manifest-forwarded native host `.dylib` export.
///
/// Manifest auto-forwarding explicitly validates the ABI so exports with floating-point
/// or aggregate by-value parameters never silently drop XMM registers on ARM64, and
/// preserves narrow integer parameter width/signedness for Apple ARM64 caller-extension.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NativeExportAbi {
    /// Up to 8 integer/pointer arguments with per-slot normalization, integer/pointer
    /// or void return (`rax`/`x0`). Bare declarations default to `[Wide; 8]` (32/64-bit
    /// integer/pointer args); narrow integer parameters must be declared in the signature
    /// so caller extension is preserved.
    IntPtr8 {
        param_norms: [NativeIntNorm; 8],
        /// Original explicit C signature when narrow params were declared (for TOML round-trip).
        signature: Option<String>,
    },
    /// Explicitly declared signature or ABI not supported by generic manifest auto-forwarding
    /// (e.g. floating-point by-value parameters/returns, which require a typed `win64_bridge!`
    /// wrapper). Rejected honestly at bind time.
    Unsupported(String),
}

impl Default for NativeExportAbi {
    fn default() -> Self {
        Self::wide_intptr8()
    }
}

impl NativeExportAbi {
    pub const fn wide_intptr8() -> Self {
        Self::IntPtr8 {
            param_norms: [NativeIntNorm::Wide; 8],
            signature: None,
        }
    }

    pub fn parse(raw: &str) -> Self {
        let trimmed = raw.trim();
        if trimmed.is_empty()
            || trimmed.eq_ignore_ascii_case("intptr8")
            || trimmed.eq_ignore_ascii_case("intptr")
            || trimmed.eq_ignore_ascii_case("int8")
            || trimmed.eq_ignore_ascii_case("int")
        {
            Self::wide_intptr8()
        } else {
            Self::Unsupported(trimmed.to_string())
        }
    }
}

/// One exported symbol binding inside `[native_modules."<guest.dll>"]`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NativeExportSpec {
    /// Host C symbol name to resolve via `dlsym`.
    pub symbol: String,
    /// Declared calling-convention contract for automatic forwarding.
    pub abi: NativeExportAbi,
}

impl NativeExportSpec {
    pub fn intptr8(symbol: impl Into<String>) -> Self {
        Self {
            symbol: symbol.into(),
            abi: NativeExportAbi::wide_intptr8(),
        }
    }

    pub fn parse_target(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        // Detect explicit C-style signature like `fixture_scale_f32(u32, f32, f64) -> f64`
        // or `c_narrow(i8, u16, bool) -> i32`.
        if let Some(lparen) = trimmed.find('(') {
            let sym = trimmed[..lparen].trim();
            if sym.is_empty() {
                return None;
            }
            let sig = trimmed[lparen..].trim();
            let abi = classify_c_signature(sig);
            return Some(Self {
                symbol: sym.to_string(),
                abi,
            });
        }
        // Optional explicit `: <abi>` suffix, e.g. `c_add : intptr8` or `c_scale : float`.
        if let Some((sym_part, abi_part)) = trimmed.split_once(':') {
            let sym = sym_part.trim();
            if sym.is_empty() {
                return None;
            }
            return Some(Self {
                symbol: sym.to_string(),
                abi: NativeExportAbi::parse(abi_part),
            });
        }
        Some(Self::intptr8(trimmed))
    }
}

fn classify_intptr_param(tok: &str) -> Option<NativeIntNorm> {
    let t = tok.trim();
    if t.is_empty() {
        return None;
    }
    if t.contains('*') {
        return Some(NativeIntNorm::Wide);
    }
    // Distinguish Win32 `BOOL` (32-bit `i32`), Win32 `BOOLEAN` (8-bit `u8`), and C99/C++
    // `bool`/`_Bool` (1-byte boolean) BEFORE case folding so `BOOL` is never truncated to 1 byte.
    match t {
        "BOOL" => return Some(NativeIntNorm::Wide),
        "bool" | "_Bool" => return Some(NativeIntNorm::Bool),
        "BOOLEAN" => return Some(NativeIntNorm::ZeroExt8),
        _ => {}
    }
    match t.to_ascii_lowercase().as_str() {
        "i8" | "int8_t" | "signed char" | "schar" => Some(NativeIntNorm::SignExt8),
        "u8" | "uint8_t" | "unsigned char" | "byte" | "uchar" => Some(NativeIntNorm::ZeroExt8),
        "i16" | "int16_t" | "short" | "signed short" => Some(NativeIntNorm::SignExt16),
        "u16" | "uint16_t" | "unsigned short" | "word" | "ushort" => {
            Some(NativeIntNorm::ZeroExt16)
        }
        // Only accept fixed-width types (or types guaranteed to have the same width on
        // Windows x64 LLP64 and macOS ARM64 LP64). Platform-dependent types like `long`,
        // `ulong`, `wchar`/`wchar_t`, and plain `char` are intentionally rejected so callers
        // must specify exact fixed-width signatures or use a typed Rust wrapper.
        "i32" | "u32" | "i64" | "u64" | "isize" | "usize" | "int" | "uint" | "size_t"
        | "ssize_t" | "int32_t" | "uint32_t" | "int64_t" | "uint64_t" | "intptr_t"
        | "uintptr_t" | "ptr" | "handle" | "hresult" | "dword" | "qword" => {
            Some(NativeIntNorm::Wide)
        }
        _ => None,
    }
}

fn is_intptr_ret_token(tok: &str) -> bool {
    let t = tok.trim();
    t.eq_ignore_ascii_case("void") || classify_intptr_param(t).is_some()
}

fn classify_c_signature(sig: &str) -> NativeExportAbi {
    let Some(inner_and_ret) = sig.strip_prefix('(') else {
        return NativeExportAbi::Unsupported(sig.to_string());
    };
    let Some((params_raw, ret_raw)) = inner_and_ret.split_once(')') else {
        return NativeExportAbi::Unsupported(sig.to_string());
    };
    let params_trimmed = params_raw.trim();
    let params: Vec<&str> = if params_trimmed.is_empty() || params_trimmed.eq_ignore_ascii_case("void") {
        Vec::new()
    } else {
        params_trimmed.split(',').map(str::trim).collect()
    };
    if params.len() > 8 {
        return NativeExportAbi::Unsupported(sig.to_string());
    }
    let mut param_norms = [NativeIntNorm::Wide; 8];
    let mut has_narrow = false;
    for (idx, p) in params.iter().enumerate() {
        let Some(norm) = classify_intptr_param(p) else {
            return NativeExportAbi::Unsupported(sig.to_string());
        };
        if norm != NativeIntNorm::Wide {
            has_narrow = true;
        }
        param_norms[idx] = norm;
    }
    let ret_trimmed = ret_raw.trim();
    if !ret_trimmed.is_empty() {
        let Some(ret_ty) = ret_trimmed.strip_prefix("->").map(str::trim) else {
            return NativeExportAbi::Unsupported(sig.to_string());
        };
        if !is_intptr_ret_token(ret_ty) {
            return NativeExportAbi::Unsupported(sig.to_string());
        }
    }
    NativeExportAbi::IntPtr8 {
        param_norms,
        signature: has_narrow.then(|| sig.to_string()),
    }
}

/// Declarative host-side native dynamic library binding for a guest DLL
/// (`[native_modules."<guest.dll>"]` in `game.toml`).
///
/// Lets a builtin guest DLL forward explicitly declared exports to a user-supplied
/// native host `.dylib` without hardcoding paths or game names in universal crates.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NativeModuleSpec {
    /// Host path to the user-supplied native dynamic library (`.dylib`).
    /// Relative paths resolve against the manifest directory (or game directory).
    pub path: String,
    /// Explicit mapping of `guest_export_name -> NativeExportSpec`.
    pub exports: BTreeMap<String, NativeExportSpec>,
}

/// Declarative per-game manifest loaded from `games/<id>/game.toml` or an `.app` bundle.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GameManifest {
    // [app]
    pub id: Option<String>,
    pub name: Option<String>,
    pub exe: Option<String>,
    pub win_dir: Option<String>,
    pub log_name: Option<String>,
    pub log_dir: Option<String>,
    pub computer_name: Option<String>,
    pub store: Option<String>,
    pub app_id: Option<String>,
    pub steam_app_id: Option<String>,

    // [runtime]
    pub builtin_overrides: Option<String>,
    pub aot_dylibs: Option<String>,
    pub aot_dir: Option<String>,
    pub preferred_base_retry: Option<bool>,
    pub v8_jitless: Option<bool>,
    pub legacy_remedy_migration: Option<bool>,
    pub upscaler: Option<UpscalerMode>,
    pub args: Option<String>,
    /// Guest launch metadata. Paths are relative to the installed game root.
    pub working_dir: Option<String>,
    pub launch_env: BTreeMap<String, String>,
    /// Optional relative paths (within the package/game dir) to bundled plugin PEs
    /// (`.dll`, `.pyd`, `.node`, `.ocx`) to include during offline AOT prewarming.
    pub bundled_plugins: Vec<String>,
    /// Optional relative subdirectories (within the package/game dir) containing
    /// bundled plugins to scan during offline AOT prewarming.
    pub plugin_dirs: Vec<String>,

    // [dlls]
    pub dlls: BTreeMap<String, DllRoute>,

    // [native_modules."<guest.dll>"]
    /// User-supplied host native dynamic libraries bound to guest DLL names.
    pub native_modules: BTreeMap<String, NativeModuleSpec>,

    // [middleware] & [middleware.<family>]
    pub middleware: BTreeMap<String, MiddlewareSelection>,

    // [cpu]
    pub cpu: CpuManifestConfig,

    // [storage]
    pub storage: StorageManifestConfig,

    // [ios]
    pub ios_seed_files: Vec<(String, String)>,

    // [knobs]
    /// Per-game runtime knob defaults (`PORT_*` or legacy `AW2_*` aliases).
    /// Applied before the runtime starts with precedence `env > game.toml > default`.
    pub knobs: BTreeMap<String, String>,
}

impl GameManifest {
    /// Load and parse a `game.toml` file from disk.
    pub fn load_file(path: &Path) -> std::io::Result<Self> {
        let text = std::fs::read_to_string(path)?;
        Ok(Self::parse(&text))
    }

    /// Discover a manifest path from:
    /// 1. `explicit` (`--manifest`),
    /// 2. `$PORT_MANIFEST`,
    /// 3. `<exe_dir>/game.toml` (flat iOS `.app`),
    /// 4. `<exe_dir>/../Resources/game.toml` (macOS `.app`).
    pub fn discover_path(explicit: Option<&Path>) -> Option<PathBuf> {
        if let Some(p) = explicit {
            return p.is_file().then(|| p.to_path_buf());
        }
        if let Some(p) = std::env::var_os("PORT_MANIFEST").filter(|v| !v.is_empty()) {
            let pb = PathBuf::from(p);
            if pb.is_file() {
                return Some(pb);
            }
        }
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                for rel in ["game.toml", "../Resources/game.toml"] {
                    let bundled = dir.join(rel);
                    if bundled.is_file() {
                        return Some(bundled);
                    }
                }
            }
        }
        None
    }

    /// Resolve a default non-empty `Game` directory inside a self-contained `.app` bundle
    /// (`<exe_dir>/Game` on flat iOS bundles, `<exe_dir>/../Resources/Game` on macOS `.app` bundles).
    pub fn bundled_game_dir() -> Option<PathBuf> {
        let non_empty_dir = |p: &Path| -> bool {
            p.is_dir()
                && std::fs::read_dir(p)
                    .ok()
                    .and_then(|mut rd| rd.next())
                    .is_some()
        };
        if let Ok(exe) = std::env::current_exe() {
            if let Some(parent) = exe.parent() {
                for rel in ["Game", "../Resources/Game"] {
                    let bundled = parent.join(rel);
                    if non_empty_dir(&bundled) {
                        return Some(bundled);
                    }
                }
            }
        }
        None
    }

    /// Split `[runtime] args` into individual Windows CLI tokens (supports double quotes).
    pub fn split_args(&self) -> Vec<String> {
        let Some(raw) = self.args.as_deref() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut cur = String::new();
        let mut in_quotes = false;
        for ch in raw.chars() {
            match ch {
                '"' => in_quotes = !in_quotes,
                c if c.is_whitespace() && !in_quotes => {
                    if !cur.is_empty() {
                        out.push(std::mem::take(&mut cur));
                    }
                }
                c => cur.push(c),
            }
        }
        if !cur.is_empty() {
            out.push(cur);
        }
        out
    }

    /// Build the effective [`DllRoutingTable`] for this manifest.
    pub fn routing_table(
        &self,
        plugin_defaults: &[(&str, &str)],
        env_override: Option<&str>,
    ) -> DllRoutingTable {
        DllRoutingTable::from_manifest(self, plugin_defaults, env_override)
    }

    /// Return the normalized set of DLLs that must be kept during storage optimization,
    /// merging `[storage].keep_dlls` with all `Guest` / `GuestOnly` DLLs from routing.
    pub fn effective_keep_dlls(&self) -> BTreeSet<String> {
        let mut out = self.routing_table(&[], None).guest_protected_dlls();
        for dll in &self.storage.keep_dlls {
            let trimmed = dll.trim();
            if !trimmed.is_empty() {
                out.insert(pe_image::normalize_dll_name(trimmed));
            }
        }
        out
    }

    /// Query the declared version string for a middleware family, if any.
    pub fn middleware_version(&self, family: &str) -> Option<&str> {
        let key = family.trim().to_ascii_lowercase();
        self.middleware
            .get(&key)
            .and_then(|sel| sel.version.as_deref())
    }

    /// Dependency-free parser for `game.toml` manifests.
    ///
    /// Supports:
    /// - `#` comments outside single/double quotes
    /// - Escape sequences in double-quoted strings and literal single-quoted strings
    /// - Quoted or unquoted keys (e.g. `"physx3_x64.dll" = "guest"` or `nrd.dll = "guest"`)
    /// - Single-line and multi-line `[ ... ]` string arrays (e.g. `[storage].keep_dlls`)
    /// - Dotted `[middleware.<family>]` sections and compact `[middleware]` entries
    /// - Legacy flat (unsectioned) keys for backwards compatibility
    pub fn parse(text: &str) -> Self {
        let mut m = Self::default();
        let mut section = String::new();
        let mut pending_array: Option<(String, String, String)> = None;

        for raw_line in text.lines() {
            let line = strip_comment(raw_line).trim();
            if line.is_empty() {
                continue;
            }

            if let Some((arr_sec, arr_key, mut buf)) = pending_array.take() {
                buf.push(' ');
                buf.push_str(line);
                if has_unquoted_char(&buf, ']') {
                    m.apply_entry(&arr_sec, &arr_key, &buf);
                } else {
                    pending_array = Some((arr_sec, arr_key, buf));
                }
                continue;
            }

            if let Some(sec) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                section = normalize_section(sec);
                continue;
            }

            let Some((raw_key, raw_val)) = split_key_value(line) else {
                continue;
            };
            let key = unquote(raw_key.trim());
            let val_trimmed = raw_val.trim();

            if val_trimmed.starts_with('[') && !has_unquoted_char(val_trimmed, ']') {
                pending_array = Some((section.clone(), key, val_trimmed.to_string()));
                continue;
            }

            m.apply_entry(&section, &key, val_trimmed);
        }

        if let Some((arr_sec, arr_key, buf)) = pending_array {
            m.apply_entry(&arr_sec, &arr_key, &buf);
        }

        m
    }

    fn apply_entry(&mut self, section: &str, raw_key: &str, raw_val: &str) {
        if section == "launch_env" {
            self.launch_env.insert(raw_key.to_string(), unquote(raw_val));
            return;
        }

        if section == "knobs" {
            let key = raw_key.trim();
            if !key.is_empty() {
                let is_quoted = (raw_val.starts_with('"') && raw_val.ends_with('"'))
                    || (raw_val.starts_with('\'') && raw_val.ends_with('\''));
                let val = if !is_quoted {
                    match raw_val.trim() {
                        "true" => "1".to_string(),
                        "false" => "0".to_string(),
                        other => other.to_string(),
                    }
                } else {
                    unquote(raw_val)
                };
                self.knobs.insert(key.to_string(), val);
            }
            return;
        }

        if section == "dlls" {
            let dll = pe_image::normalize_dll_name(raw_key);
            let val = unquote(raw_val);
            if let Some(route) = DllRoute::parse(&val) {
                self.dlls.insert(dll, route);
            }
            return;
        }

        if let Some(raw_dll) = section.strip_prefix("native_modules.") {
            let dll_trimmed = raw_dll.trim();
            if dll_trimmed.is_empty() {
                return;
            }
            let dll = pe_image::normalize_dll_name(dll_trimmed);
            let entry = self.native_modules.entry(dll).or_default();
            let key_trimmed = raw_key.trim();
            if key_trimmed.eq_ignore_ascii_case("path") {
                entry.path = unquote(raw_val);
            } else if key_trimmed.eq_ignore_ascii_case("exports") {
                for item in parse_string_list_value(raw_val) {
                    let trimmed = item.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let (guest_name, target_raw) = match trimmed.split_once("->") {
                        Some((lhs, rhs)) if !lhs.contains('(') => (lhs.trim(), rhs.trim()),
                        _ => {
                            let guest = trimmed
                                .split(['(', ':'])
                                .next()
                                .unwrap_or(trimmed)
                                .trim();
                            (guest, trimmed)
                        }
                    };
                    if !guest_name.is_empty() {
                        if let Some(spec) = NativeExportSpec::parse_target(target_raw) {
                            entry.exports.insert(guest_name.to_string(), spec);
                        }
                    }
                }
            } else if let Some(guest_sym) = key_trimmed
                .strip_prefix("export.")
                .or_else(|| key_trimmed.strip_prefix("EXPORT."))
            {
                let g = unquote(guest_sym.trim());
                let h = unquote(raw_val);
                if !g.is_empty() {
                    if let Some(spec) = NativeExportSpec::parse_target(&h) {
                        entry.exports.insert(g, spec);
                    }
                }
            }
            return;
        }

        if let Some(family) = section.strip_prefix("middleware.") {
            let fam_key = family.trim().to_ascii_lowercase();
            if fam_key.is_empty() {
                return;
            }
            let key_lower = raw_key.trim().to_ascii_lowercase();
            let val = unquote(raw_val);
            let entry = self.middleware.entry(fam_key).or_default();
            match key_lower.as_str() {
                "version" => {
                    if !val.is_empty() {
                        entry.version = Some(val);
                    }
                }
                "mode" => {
                    if let Some(route) = DllRoute::parse(&val) {
                        entry.mode = Some(route);
                    }
                }
                _ => {}
            }
            return;
        }

        if section == "middleware" {
            let key_lower = raw_key.trim().to_ascii_lowercase();
            let val = unquote(raw_val);
            if let Some((fam, field)) = key_lower.split_once('.') {
                let entry = self.middleware.entry(fam.trim().to_string()).or_default();
                match field.trim() {
                    "version" if !val.is_empty() => entry.version = Some(val),
                    "mode" => {
                        if let Some(route) = DllRoute::parse(&val) {
                            entry.mode = Some(route);
                        }
                    }
                    _ => {}
                }
            } else if !key_lower.is_empty() {
                let entry = self.middleware.entry(key_lower).or_default();
                apply_compact_middleware_value(entry, &val);
            }
            return;
        }

        let key = raw_key.trim().to_ascii_lowercase();
        let qualified = if section.is_empty() {
            key
        } else {
            format!("{section}.{key}")
        };

        if qualified == "storage.keep_dlls" {
            self.storage.keep_dlls = parse_string_list_value(raw_val);
            return;
        }
        if matches!(
            qualified.as_str(),
            "bundled_plugins" | "runtime.bundled_plugins"
        ) {
            self.bundled_plugins = parse_string_list_value(raw_val);
            return;
        }
        if matches!(qualified.as_str(), "plugin_dirs" | "runtime.plugin_dirs") {
            self.plugin_dirs = parse_string_list_value(raw_val);
            return;
        }

        let val = unquote(raw_val);
        match qualified.as_str() {
            "id" | "app.id" => self.id = Some(val),
            "name" | "app.name" => self.name = Some(val),
            "exe" | "app.exe" => self.exe = Some(val),
            "win_dir" | "app.win_dir" => self.win_dir = Some(val),
            "log_name" | "app.log_name" => self.log_name = Some(val),
            "log_dir" | "app.log_dir" => self.log_dir = Some(val),
            "computer_name" | "app.computer_name" => self.computer_name = Some(val),
            "store" | "app.store" => self.store = Some(val),
            "app_id" | "app.app_id" => self.app_id = Some(val),
            "working_dir" | "runtime.working_dir" => self.working_dir = Some(val),
            "steam_app_id" | "app.steam_app_id" => self.steam_app_id = Some(val),
            "builtin_overrides" | "runtime.builtin_overrides" => self.builtin_overrides = Some(val),
            "aot_dylibs" | "runtime.aot_dylibs" => self.aot_dylibs = Some(val),
            "aot_dir" | "runtime.aot_dir" => self.aot_dir = Some(val),
            "preferred_base_retry" | "runtime.preferred_base_retry" => {
                self.preferred_base_retry = parse_bool(&val)
            }
            "v8_jitless" | "runtime.v8_jitless" => self.v8_jitless = parse_bool(&val),
            "legacy_remedy_migration" | "runtime.legacy_remedy_migration" => {
                self.legacy_remedy_migration = parse_bool(&val)
            }
            "upscaler" | "runtime.upscaler" => {
                if let Some(mode) = UpscalerMode::parse(&val) {
                    self.upscaler = Some(mode);
                }
            }
            "args" | "runtime.args" | "game_args" | "runtime.game_args" => self.args = Some(val),
            "cpu.mode" => {
                if let Some(mode) = CpuMode::parse(&val) {
                    self.cpu.mode = Some(mode);
                }
            }
            "cpu.max_cores" => {
                if let Ok(n) = val.trim().parse::<u32>() {
                    if n >= 1 {
                        self.cpu.max_cores = Some(n);
                    }
                }
            }
            "storage.archive_repacker" => self.storage.archive_repacker = Some(val),
            "storage.archive_dir" => self.storage.archive_dir = Some(val),
            "ios.seed_file" => {
                if let Some((src, dst)) = val.split_once("->") {
                    let s = src.trim();
                    let d = dst.trim();
                    if !s.is_empty() && !d.is_empty() {
                        self.ios_seed_files.push((s.to_string(), d.to_string()));
                    }
                }
            }
            _ => {}
        }
    }

    /// Serialize this manifest into clean, deterministic TOML that round-trips through [`Self::parse`].
    pub fn to_toml(&self) -> String {
        let mut out = String::new();
        let mut wrote_section = false;

        let mut start_section = |out: &mut String, header: &str| {
            if wrote_section {
                out.push('\n');
            }
            out.push('[');
            out.push_str(header);
            out.push_str("]\n");
            wrote_section = true;
        };

        let has_app = self.id.is_some()
            || self.name.is_some()
            || self.exe.is_some()
            || self.win_dir.is_some()
            || self.log_name.is_some()
            || self.log_dir.is_some()
            || self.computer_name.is_some()
            || self.store.is_some()
            || self.app_id.is_some()
            || self.steam_app_id.is_some();
        if has_app {
            start_section(&mut out, "app");
            push_opt_str(&mut out, "id", self.id.as_deref());
            push_opt_str(&mut out, "name", self.name.as_deref());
            push_opt_str(&mut out, "exe", self.exe.as_deref());
            push_opt_str(&mut out, "win_dir", self.win_dir.as_deref());
            push_opt_str(&mut out, "log_name", self.log_name.as_deref());
            push_opt_str(&mut out, "log_dir", self.log_dir.as_deref());
            push_opt_str(&mut out, "computer_name", self.computer_name.as_deref());
            push_opt_str(&mut out, "store", self.store.as_deref());
            push_opt_str(&mut out, "app_id", self.app_id.as_deref());
            push_opt_str(&mut out, "steam_app_id", self.steam_app_id.as_deref());
        }

        let has_runtime = self.preferred_base_retry.is_some()
            || self.v8_jitless.is_some()
            || self.legacy_remedy_migration.is_some()
            || self.upscaler.is_some()
            || self.builtin_overrides.is_some()
            || self.aot_dylibs.is_some()
            || self.aot_dir.is_some()
            || self.working_dir.is_some()
            || self.args.is_some()
            || !self.bundled_plugins.is_empty()
            || !self.plugin_dirs.is_empty();
        if has_runtime {
            start_section(&mut out, "runtime");
            push_opt_bool(&mut out, "preferred_base_retry", self.preferred_base_retry);
            push_opt_bool(&mut out, "v8_jitless", self.v8_jitless);
            push_opt_bool(
                &mut out,
                "legacy_remedy_migration",
                self.legacy_remedy_migration,
            );
            push_opt_str(&mut out, "upscaler", self.upscaler.map(UpscalerMode::to_toml_value));
            push_opt_str(
                &mut out,
                "builtin_overrides",
                self.builtin_overrides.as_deref(),
            );
            push_opt_str(&mut out, "aot_dylibs", self.aot_dylibs.as_deref());
            push_opt_str(&mut out, "aot_dir", self.aot_dir.as_deref());
            push_opt_str(&mut out, "working_dir", self.working_dir.as_deref());
            push_opt_str(&mut out, "args", self.args.as_deref());
            push_string_array(&mut out, "bundled_plugins", &self.bundled_plugins);
            push_string_array(&mut out, "plugin_dirs", &self.plugin_dirs);
        }

        for (family, sel) in &self.middleware {
            if sel.version.is_none() && sel.mode.is_none() {
                continue;
            }
            let header = format!("middleware.{family}");
            start_section(&mut out, &header);
            push_opt_str(&mut out, "version", sel.version.as_deref());
            if let Some(route) = &sel.mode {
                let v = route.to_toml_value();
                push_opt_str(&mut out, "mode", Some(&v));
            }
        }

        if !self.dlls.is_empty() {
            start_section(&mut out, "dlls");
            for (dll, route) in &self.dlls {
                out.push_str(&format!(
                    "\"{}\" = \"{}\"\n",
                    escape_toml_str(dll),
                    escape_toml_str(&route.to_toml_value())
                ));
            }
        }

        for (dll, spec) in &self.native_modules {
            if spec.path.is_empty() && spec.exports.is_empty() {
                continue;
            }
            let header = format!("native_modules.\"{}\"", escape_toml_str(dll));
            start_section(&mut out, &header);
            if !spec.path.is_empty() {
                push_opt_str(&mut out, "path", Some(&spec.path));
            }
            if !spec.exports.is_empty() {
                let items: Vec<String> = spec
                    .exports
                    .iter()
                    .map(|(guest, exp)| match &exp.abi {
                        NativeExportAbi::IntPtr8 {
                            signature: Some(sig),
                            ..
                        } => format!("{guest} -> {}{sig}", exp.symbol),
                        NativeExportAbi::IntPtr8 {
                            signature: None, ..
                        } => {
                            if guest == &exp.symbol {
                                guest.clone()
                            } else {
                                format!("{guest} -> {}", exp.symbol)
                            }
                        }
                        NativeExportAbi::Unsupported(sig) => {
                            if sig.starts_with('(') {
                                format!("{guest} -> {}{sig}", exp.symbol)
                            } else {
                                format!("{guest} -> {} : {sig}", exp.symbol)
                            }
                        }
                    })
                    .collect();
                push_string_array(&mut out, "exports", &items);
            }
        }

        if self.cpu.mode.is_some() || self.cpu.max_cores.is_some() {
            start_section(&mut out, "cpu");
            if let Some(mode) = self.cpu.mode {
                push_opt_str(&mut out, "mode", Some(mode.to_toml_value()));
            }
            push_opt_u32(&mut out, "max_cores", self.cpu.max_cores);
        }

        let has_storage = self.storage.archive_repacker.is_some()
            || self.storage.archive_dir.is_some()
            || !self.storage.keep_dlls.is_empty();
        if has_storage {
            start_section(&mut out, "storage");
            push_opt_str(
                &mut out,
                "archive_repacker",
                self.storage.archive_repacker.as_deref(),
            );
            push_opt_str(&mut out, "archive_dir", self.storage.archive_dir.as_deref());
            if !self.storage.keep_dlls.is_empty() {
                out.push_str("keep_dlls = [");
                for (idx, dll) in self.storage.keep_dlls.iter().enumerate() {
                    if idx > 0 {
                        out.push_str(", ");
                    }
                    out.push('"');
                    out.push_str(&escape_toml_str(dll));
                    out.push('"');
                }
                out.push_str("]\n");
            }
        }

        if !self.ios_seed_files.is_empty() {
            start_section(&mut out, "ios");
            for (src, dst) in &self.ios_seed_files {
                let combined = format!("{src} -> {dst}");
                push_opt_str(&mut out, "seed_file", Some(&combined));
            }
        }

        for (section, values) in [("launch_env", &self.launch_env), ("knobs", &self.knobs)] {
            if values.is_empty() {
                continue;
            }
            start_section(&mut out, section);
            for (k, v) in values {
                let bare_ok = !k.is_empty()
                    && k.bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
                if bare_ok {
                    out.push_str(&format!("{k} = \"{}\"\n", escape_toml_str(v)));
                } else {
                    out.push_str(&format!(
                        "\"{}\" = \"{}\"\n",
                        escape_toml_str(k),
                        escape_toml_str(v)
                    ));
                }
            }
        }

        out
    }
}

fn apply_compact_middleware_value(entry: &mut MiddlewareSelection, val: &str) {
    let trimmed = val.trim();
    if trimmed.is_empty() {
        return;
    }
    if let Some(route) = DllRoute::parse(trimmed) {
        entry.mode = Some(route);
        return;
    }
    if let Some((ver, mode_str)) = trimmed.split_once(':') {
        let ver = ver.trim();
        let mode_str = mode_str.trim();
        if !ver.is_empty() {
            entry.version = Some(ver.to_string());
        }
        if let Some(route) = DllRoute::parse(mode_str) {
            entry.mode = Some(route);
        }
    } else {
        entry.version = Some(trimmed.to_string());
    }
}

fn normalize_section(sec: &str) -> String {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (i, ch) in sec.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && in_double {
            escaped = true;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
        } else if ch == '\'' && !in_double {
            in_single = !in_single;
        } else if ch == '.' && !in_double && !in_single {
            parts.push(unquote(sec[start..i].trim()).to_ascii_lowercase());
            start = i + 1;
        }
    }
    parts.push(unquote(sec[start..].trim()).to_ascii_lowercase());
    parts.join(".")
}

fn strip_comment(line: &str) -> &str {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (i, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && in_double {
            escaped = true;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
        } else if ch == '\'' && !in_double {
            in_single = !in_single;
        } else if ch == '#' && !in_double && !in_single {
            return &line[..i];
        }
    }
    line
}

fn split_key_value(line: &str) -> Option<(&str, &str)> {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (i, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && in_double {
            escaped = true;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
        } else if ch == '\'' && !in_double {
            in_single = !in_single;
        } else if ch == '=' && !in_double && !in_single {
            return Some((&line[..i], &line[i + 1..]));
        }
    }
    None
}

fn has_unquoted_char(s: &str, needle: char) -> bool {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for ch in s.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && in_double {
            escaped = true;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
        } else if ch == '\'' && !in_double {
            in_single = !in_single;
        } else if ch == needle && !in_double && !in_single {
            return true;
        }
    }
    false
}

fn parse_string_array(raw: &str) -> Vec<String> {
    let inner = raw
        .trim()
        .strip_prefix('[')
        .unwrap_or(raw)
        .trim();
    // Strip at the first unquoted `]`.
    let mut end_idx = inner.len();
    {
        let mut in_double = false;
        let mut in_single = false;
        let mut escaped = false;
        for (i, ch) in inner.char_indices() {
            if escaped {
                escaped = false;
                continue;
            }
            if ch == '\\' && in_double {
                escaped = true;
                continue;
            }
            if ch == '"' && !in_single {
                in_double = !in_double;
            } else if ch == '\'' && !in_double {
                in_single = !in_single;
            } else if ch == ']' && !in_double && !in_single {
                end_idx = i;
                break;
            }
        }
    }
    let body = &inner[..end_idx];

    let mut items = Vec::new();
    let mut start = 0usize;
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;

    for (i, ch) in body.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' && in_double {
            escaped = true;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
        } else if ch == '\'' && !in_double {
            in_single = !in_single;
        } else if ch == ',' && !in_double && !in_single {
            let tok = body[start..i].trim();
            if !tok.is_empty() {
                items.push(unquote(tok));
            }
            start = i + 1;
        }
    }
    let tail = body[start..].trim();
    if !tail.is_empty() {
        items.push(unquote(tail));
    }
    items
}

fn unquote(v: &str) -> String {
    if let Some(inner) = v.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        let mut out = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if c == '\\' {
                match chars.next() {
                    Some('\\') => out.push('\\'),
                    Some('"') => out.push('"'),
                    Some('n') => out.push('\n'),
                    Some('r') => out.push('\r'),
                    Some('t') => out.push('\t'),
                    Some(other) => {
                        out.push('\\');
                        out.push(other);
                    }
                    None => out.push('\\'),
                }
            } else {
                out.push(c);
            }
        }
        out
    } else if let Some(inner) = v.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
        inner.to_string()
    } else {
        v.to_string()
    }
}

fn escape_toml_str(s: &str) -> String {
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

fn parse_string_list_value(raw_val: &str) -> Vec<String> {
    if raw_val.starts_with('[') {
        parse_string_array(raw_val)
    } else {
        let val = unquote(raw_val);
        val.split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect()
    }
}

fn push_string_array(out: &mut String, key: &str, items: &[String]) {
    if items.is_empty() {
        return;
    }
    out.push_str(key);
    out.push_str(" = [");
    for (idx, item) in items.iter().enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        out.push('"');
        out.push_str(&escape_toml_str(item));
        out.push('"');
    }
    out.push_str("]\n");
}

fn push_opt_str(out: &mut String, key: &str, val: Option<&str>) {
    if let Some(v) = val {
        out.push_str(&format!("{key} = \"{}\"\n", escape_toml_str(v)));
    }
}

fn push_opt_bool(out: &mut String, key: &str, val: Option<bool>) {
    if let Some(v) = val {
        out.push_str(&format!("{key} = {v}\n"));
    }
}

fn push_opt_u32(out: &mut String, key: &str, val: Option<u32>) {
    if let Some(v) = val {
        out.push_str(&format!("{key} = {v}\n"));
    }
}

fn parse_bool(s: &str) -> Option<bool> {
    match s.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" => Some(true),
        "false" | "0" | "no" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .to_path_buf()
    }

    #[test]
    fn parses_repo_game_manifests() {
        let root = workspace_root();

        let aw2 = GameManifest::load_file(&root.join("games/alan-wake-2/game.toml")).unwrap();
        assert_eq!(aw2.id.as_deref(), Some("alan-wake-2"));
        assert_eq!(aw2.name.as_deref(), Some("Alan Wake 2"));
        assert_eq!(aw2.exe.as_deref(), Some("AlanWake2.exe"));
        assert_eq!(aw2.win_dir.as_deref(), Some("C:\\Games\\AlanWake2"));
        assert_eq!(aw2.log_name.as_deref(), Some("AlanWake2.log"));
        assert_eq!(aw2.computer_name.as_deref(), Some("AW2PORT"));
        assert_eq!(aw2.preferred_base_retry, Some(true));
        assert_eq!(aw2.v8_jitless, Some(true));
        assert_eq!(aw2.legacy_remedy_migration, Some(true));
        assert_eq!(aw2.split_args(), vec!["-epicuserid=Default-Epic-User"]);
        assert_eq!(aw2.storage.archive_repacker.as_deref(), Some("aw2-data"));
        assert_eq!(aw2.storage.archive_dir.as_deref(), Some("data_pack2"));
        assert!(aw2.storage.keep_dlls.iter().any(|d| d == "NRD.dll"));
        assert!(aw2.storage.keep_dlls.iter().any(|d| d == "PhysX3_x64.dll"));
        assert_eq!(
            aw2.ios_seed_files,
            vec![(
                "ios-renderer.ini".to_string(),
                "AppData/Local/Remedy/AlanWake2/renderer.ini".to_string()
            )]
        );
        let keep = aw2.effective_keep_dlls();
        assert!(keep.contains("nrd.dll"));
        assert!(keep.contains("physx3_x64.dll"));
        assert!(keep.contains("pxfoundation_x64.dll"));

        let ow = GameManifest::load_file(&root.join("games/overwatch/game.toml")).unwrap();
        assert_eq!(ow.id.as_deref(), Some("overwatch"));
        assert_eq!(ow.exe.as_deref(), Some("Overwatch.exe"));
        assert_eq!(ow.steam_app_id.as_deref(), Some("2357570"));
        assert_eq!(ow.preferred_base_retry, Some(false));
        assert_eq!(ow.v8_jitless, Some(false));
        assert_eq!(ow.legacy_remedy_migration, Some(false));

        let tpl = GameManifest::load_file(&root.join("games/_template/game.toml")).unwrap();
        assert_eq!(tpl.id.as_deref(), Some("my-game"));
        assert_eq!(tpl.name.as_deref(), Some("My Game"));
        assert_eq!(tpl.exe.as_deref(), Some("MyGame.exe"));
        assert_eq!(tpl.win_dir.as_deref(), Some("C:\\Games\\MyGame"));
    }

    #[test]
    fn parses_multiline_arrays_and_compact_middleware() {
        let src = r#"
[app]
id = "sample"
name = "Sample Game"

[middleware]
physx = "4.1:guest"
fmod = "1.10:builtin:fmod.dll"
nrd = "guest-only"
oodle = "8"

[dlls]
"custom_foo.dll" = "alias:bar.dll"
nrd.dll = "guest"

[storage]
keep_dlls = [
    "NRD.dll", # inline comment
    "PhysX_64.dll",
    'oo2core_8_win64.dll',
]
"#;
        let m = GameManifest::parse(src);
        assert_eq!(m.middleware_version("physx"), Some("4.1"));
        assert_eq!(m.middleware["physx"].mode, Some(DllRoute::Guest));
        assert_eq!(m.middleware_version("fmod"), Some("1.10"));
        assert_eq!(
            m.middleware["fmod"].mode,
            Some(DllRoute::Builtin {
                provider: Some("fmod.dll".into())
            })
        );
        assert_eq!(m.middleware_version("nrd"), None);
        assert_eq!(m.middleware["nrd"].mode, Some(DllRoute::GuestOnly));
        assert_eq!(m.middleware_version("oodle"), Some("8"));
        assert_eq!(m.middleware["oodle"].mode, None);

        assert_eq!(
            m.dlls.get("custom_foo.dll"),
            Some(&DllRoute::Alias("bar.dll".into()))
        );
        assert_eq!(m.dlls.get("nrd.dll"), Some(&DllRoute::Guest));
        assert_eq!(
            m.storage.keep_dlls,
            vec!["NRD.dll", "PhysX_64.dll", "oo2core_8_win64.dll"]
        );

        let effective = m.effective_keep_dlls();
        assert!(effective.contains("physx_64.dll"));
        assert!(effective.contains("physxcommon_64.dll"));
        assert!(effective.contains("physxcooking_64.dll"));
        assert!(effective.contains("physxfoundation_64.dll"));
        assert!(effective.contains("nrd.dll"));
        assert!(effective.contains("oo2core_8_win64.dll"));
    }

    #[test]
    fn to_toml_roundtrip() {
        let mut original = GameManifest {
            id: Some("roundtrip-test".into()),
            name: Some("Roundtrip \"Game\"".into()),
            exe: Some("Game.exe".into()),
            win_dir: Some("C:\\Games\\Roundtrip".into()),
            log_name: Some("Game.log".into()),
            log_dir: Some("Logs/Game".into()),
            computer_name: Some("WIN64PORT".into()),
            store: Some("steam".into()),
            app_id: Some("999999".into()),
            steam_app_id: Some("999999".into()),
            working_dir: Some("Binaries/Win64".into()),
            launch_env: BTreeMap::from([
                ("GameLocale".into(), "en-US".into()),
                ("Game.Locale".into(), "quoted".into()),
            ]),
            builtin_overrides: Some("-bink2w64.dll,steam_api64.dll".into()),
            aot_dylibs: Some("foo.dylib".into()),
            aot_dir: Some("aot-cache".into()),
            preferred_base_retry: Some(true),
            v8_jitless: Some(false),
            legacy_remedy_migration: Some(false),
            upscaler: Some(UpscalerMode::Spatial),
            args: Some("-lang \"en US\" -flag=1".into()),
            bundled_plugins: vec![
                "plugins/ext.pyd".into(),
                "native/addon.node".into(),
            ],
            plugin_dirs: vec!["plugins".into(), "controls".into()],
            dlls: BTreeMap::new(),
            native_modules: BTreeMap::new(),
            middleware: BTreeMap::new(),
            cpu: CpuManifestConfig {
                mode: Some(CpuMode::Cap),
                max_cores: Some(16),
            },
            storage: StorageManifestConfig {
                keep_dlls: vec!["NRD.dll".into(), "PhysX3_x64.dll".into()],
                archive_repacker: Some("custom-repacker".into()),
                archive_dir: Some("paks".into()),
            },
            ios_seed_files: vec![(
                "ios.ini".into(),
                "AppData/Local/Test/ios.ini".into(),
            )],
            knobs: BTreeMap::new(),
        };
        original
            .knobs
            .insert("PORT_METALFX".into(), "0".into());
        original
            .knobs
            .insert("PORT_VRAM_MB".into(), "8192".into());
        original.dlls.insert("nrd.dll".into(), DllRoute::Guest);
        original.dlls.insert(
            "old_xinput.dll".into(),
            DllRoute::Alias("xinput1_4.dll".into()),
        );
        original.dlls.insert(
            "custom_vid.dll".into(),
            DllRoute::Builtin {
                provider: Some("bink2w64.dll".into()),
            },
        );
        original
            .dlls
            .insert("telemetry.dll".into(), DllRoute::Disabled);
        original.middleware.insert(
            "physx".into(),
            MiddlewareSelection {
                version: Some("3.4".into()),
                mode: Some(DllRoute::GuestOnly),
            },
        );
        original.middleware.insert(
            "fmod".into(),
            MiddlewareSelection {
                version: Some("2.02".into()),
                mode: Some(DllRoute::Guest),
            },
        );
        let mut nm_exports = BTreeMap::new();
        nm_exports.insert("ExampleAdd".into(), NativeExportSpec::intptr8("ExampleAdd"));
        nm_exports.insert("ExampleFill".into(), NativeExportSpec::intptr8("c_example_fill"));
        nm_exports.insert(
            "ExampleNarrow".into(),
            NativeExportSpec::parse_target("c_narrow(i8, u16, bool) -> i32").unwrap(),
        );
        nm_exports.insert(
            "ExampleFloat".into(),
            NativeExportSpec {
                symbol: "c_scale".into(),
                abi: NativeExportAbi::Unsupported("(u32, f32, f64) -> f64".into()),
            },
        );
        original.native_modules.insert(
            "example_host.dll".into(),
            NativeModuleSpec {
                path: "native/libexample_host.dylib".into(),
                exports: nm_exports,
            },
        );

        let serialized = original.to_toml();
        let reparsed = GameManifest::parse(&serialized);
        assert_eq!(reparsed, original);
        assert_eq!(reparsed.split_args(), vec!["-lang", "en US", "-flag=1"]);

        // Native modules default to Builtin routing unless overridden by [dlls].
        let routing = reparsed.routing_table(&[], None);
        assert!(routing.is_builtin_override("example_host.dll"));

        // Platform-dependent C types (`long`, `ulong`, `wchar`, `wchar_t`, plain `char`)
        // differ between Windows x64 (LLP64) and macOS ARM64 (LP64) and must be rejected
        // as Unsupported rather than forwarded verbatim.
        for sig in [
            "check(long) -> int",
            "check(ulong) -> int",
            "check(int) -> long",
            "check(wchar) -> u16",
            "check(wchar_t) -> u16",
            "check(char) -> int",
            "check(Bool) -> int",
        ] {
            let parsed = NativeExportSpec::parse_target(sig).expect("parse target");
            assert!(
                matches!(parsed.abi, NativeExportAbi::Unsupported(_)),
                "platform-dependent signature {sig:?} must be Unsupported, got {:?}",
                parsed.abi
            );
        }
        // Win32 `BOOL` is 32-bit `i32` (must NOT truncate `0x100` to `0`), Win32 `BOOLEAN`
        // is 8-bit `u8`, and C `bool`/`_Bool` is 1-byte boolean.
        let win_bool = NativeExportSpec::parse_target("check(BOOL, bool, _Bool, BOOLEAN) -> i32")
            .expect("parse bool variants");
        match win_bool.abi {
            NativeExportAbi::IntPtr8 { param_norms, .. } => {
                assert_eq!(param_norms[0], NativeIntNorm::Wide);
                assert_eq!(param_norms[0].normalize(0x100), 0x100);
                assert_eq!(param_norms[1], NativeIntNorm::Bool);
                assert_eq!(param_norms[2], NativeIntNorm::Bool);
                assert_eq!(param_norms[3], NativeIntNorm::ZeroExt8);
                assert_eq!(param_norms[3].normalize(0xDEAD_0002), 2);
            }
            other => panic!("expected IntPtr8, got {other:?}"),
        }
        // Pointers to platform-dependent types remain 64-bit pointers on both ABIs.
        let ptr_spec = NativeExportSpec::parse_target("check(const wchar_t *, long *) -> i32")
            .expect("parse pointer target");
        assert!(matches!(ptr_spec.abi, NativeExportAbi::IntPtr8 { .. }));
    }

    #[test]
    fn parses_knobs_section_types() {
        let src = r#"
[app]
id = "knobs-test"

[knobs]
PORT_METALFX = false
PORT_JIT_RAS = true
PORT_VRAM_MB = 8192
PORT_AUDIO_RATE = "48000"
AW2_DLL_AOT = "1"
"#;
        let m = GameManifest::parse(src);
        assert_eq!(m.knobs.get("PORT_METALFX").map(String::as_str), Some("0"));
        assert_eq!(m.knobs.get("PORT_JIT_RAS").map(String::as_str), Some("1"));
        assert_eq!(m.knobs.get("PORT_VRAM_MB").map(String::as_str), Some("8192"));
        assert_eq!(
            m.knobs.get("PORT_AUDIO_RATE").map(String::as_str),
            Some("48000")
        );
        assert_eq!(m.knobs.get("AW2_DLL_AOT").map(String::as_str), Some("1"));
        assert!(crate::knobs::validate_manifest_knobs(&m.knobs).is_empty());
    }

    #[test]
    fn parses_cpu_section_modes_and_max_cores() {
        let p_cores = GameManifest::parse(
            r#"
[app]
id = "cpu-pcores"

[cpu]
mode = "p_cores"
max_cores = 16
"#,
        );
        assert_eq!(p_cores.cpu.mode, Some(CpuMode::PCores));
        assert_eq!(p_cores.cpu.max_cores, Some(16));
        assert_eq!(GameManifest::parse(&p_cores.to_toml()).cpu, p_cores.cpu);

        let all = GameManifest::parse("[cpu]\nmode = \"all\"\n");
        assert_eq!(all.cpu.mode, Some(CpuMode::All));
        assert_eq!(all.cpu.max_cores, None);

        let cap = GameManifest::parse("[cpu]\nmode = \"cap\"\nmax_cores = 12\n");
        assert_eq!(cap.cpu.mode, Some(CpuMode::Cap));
        assert_eq!(cap.cpu.max_cores, Some(12));

        // Zero max_cores and unknown mode are ignored safely.
        let bad = GameManifest::parse("[cpu]\nmode = \"bogus\"\nmax_cores = 0\n");
        assert_eq!(bad.cpu.mode, None);
        assert_eq!(bad.cpu.max_cores, None);
    }

    #[test]
    fn parses_runtime_upscaler_modes_and_roundtrips() {
        for (raw, expected) in [
            ("temporal", UpscalerMode::Temporal),
            ("SPATIAL", UpscalerMode::Spatial),
            ("off", UpscalerMode::Off),
        ] {
            let src = format!("[app]\nid = \"upscaler-test\"\n\n[runtime]\nupscaler = \"{raw}\"\n");
            let m = GameManifest::parse(&src);
            assert_eq!(m.upscaler, Some(expected));
            let rt = GameManifest::parse(&m.to_toml());
            assert_eq!(rt.upscaler, Some(expected));
        }
        assert_eq!(UpscalerMode::default(), UpscalerMode::Temporal);
        assert_eq!(UpscalerMode::parse("invalid"), None);
        assert_eq!(
            GameManifest::parse("[runtime]\nupscaler = \"bogus\"\n").upscaler,
            None
        );
        assert_eq!(
            UpscalerMode::from_legacy_flags(true, true),
            UpscalerMode::Temporal
        );
        assert_eq!(
            UpscalerMode::from_legacy_flags(true, false),
            UpscalerMode::Spatial
        );
        assert_eq!(
            UpscalerMode::from_legacy_flags(false, true),
            UpscalerMode::Off
        );
        assert_eq!(
            UpscalerMode::from_legacy_flags(false, false),
            UpscalerMode::Off
        );
    }
}
