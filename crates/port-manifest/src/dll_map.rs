//! Canonical Windows DLL name mapping and declarative DLL routing tables.
//!
//! Centralizes:
//! - [`canonical_dll`]: API-set, forwarder, and versioned-DLL aliasing to builtin module names.
//! - [`DEFAULT_BUILTIN_OVERRIDES`]: Game-dir DLLs replaced by native ARM64 builtins by default.
//! - [`DllRoute`] & [`DllRoutingTable`]: Layered per-DLL routing policy across defaults,
//!   plugins, legacy `builtin_overrides`, `[middleware.*]`, `[dlls]`, and environment overrides.

use std::collections::{BTreeMap, BTreeSet};

use crate::manifest::GameManifest;
use crate::middleware;

/// The catalog uses the standard `#<decimal>` spelling as an internal
/// key for an export without a PE name. Require an exact matching slot
/// so a literal symbol such as "#12x" or "#012" stays a name.
pub fn ordinal_only_key(symbol: &str, ordinal: Option<u16>) -> bool {
    let (Some(number), Some(slot)) = (symbol.strip_prefix('#'), ordinal) else {
        return false;
    };
    slot != 0 && !number.starts_with(['0', '+']) && number.parse::<u16>() == Ok(slot)
}

/// Map API-set and alias DLL names to the canonical builtin module name that implements them.
///
/// Input may be any case, with or without directory components or a `.dll` suffix.
pub fn canonical_dll(dll: &str) -> String {
    let n = pe_image::normalize_dll_name(dll);
    if n.starts_with("api-ms-win-crt-") {
        return "ucrtbase.dll".into();
    }
    if n.starts_with("api-ms-win-security-dpapi-") || n.starts_with("api-ms-win-core-dpapi-") {
        return "dpapi.dll".into();
    }
    if n.starts_with("api-ms-win-eventing-tdh-") {
        return "tdh.dll".into();
    }
    if n.starts_with("api-ms-win-core-registry-")
        || n.starts_with("api-ms-win-service-")
        || n.starts_with("api-ms-win-eventing-")
        || n.starts_with("api-ms-win-security-")
    {
        return "advapi32.dll".into();
    }
    if n.starts_with("api-ms-win-core-com-")
        || n.starts_with("api-ms-win-core-winrt-")
        || n == "iprop.dll"
    {
        return "ole32.dll".into();
    }
    if n.starts_with("api-ms-win-ro-typeresolution-") {
        return "wintypes.dll".into();
    }
    if n.starts_with("api-ms-win-ro-metadata-") {
        return "rometadata.dll".into();
    }
    if n.starts_with("api-ms-win-core-version-") {
        return "version.dll".into();
    }
    if n.starts_with("api-ms-win-shcore-") || n.starts_with("api-ms-win-downlevel-shlwapi-l2-") {
        return "shcore.dll".into();
    }
    if n.starts_with("api-ms-win-ntuser-") {
        return "user32.dll".into();
    }
    if n.starts_with("api-ms-win-core-")
        || n.starts_with("api-ms-win-appmodel-")
        || n == "lz32.dll"
    {
        return "kernel32.dll".into();
    }
    if n.starts_with("ext-ms-win-security-credui-") {
        return "credui.dll".into();
    }
    if n.starts_with("ext-ms-win-security-cryptui-") {
        return "cryptui.dll".into();
    }
    if n.starts_with("ext-ms-win-profapi-") {
        return "profapi.dll".into();
    }
    if n.starts_with("ext-ms-win-ntuser-uicontext-ext-")
        || n.starts_with("ext-ms-win-gdi-dc-")
    {
        return "win32u.dll".into();
    }
    if n.starts_with("ext-ms-win-cluster-resutils-") {
        return "resutils.dll".into();
    }
    if n.starts_with("ext-ms-win-wer-reporting-") || n.starts_with("ext-ms-win-wer-wct-") {
        return "wer.dll".into();
    }
    if n.starts_with("ext-ms-win-dxcore-") {
        return "dxcore.dll".into();
    }
    // Wine routes WDDM kernel thunks to dxcore. The runtime's DXCore
    // provider exposes only user-mode adapter discovery and notifications.
    if n.starts_with("ext-ms-win-dx-d3dkmt-dxcore-") {
        return n;
    }
    // Keep the explicit runtime providers above for functions implemented
    // outside Wine's host module. Resolve otherwise unhandled API sets from
    // the same table that backs the guest PEB. Empty hosts stay unresolved.
    if n.starts_with("api-ms-win-devices-config-") {
        return "setupapi.dll".into();
    }
    if n.starts_with("ext-ms-") || n.starts_with("api-ms-") {
        return crate::api_sets::host_for_normalized(&n).map(canonical_dll).unwrap_or(n);
    }
    if matches!(
        n.as_str(),
        "xaudio2_0.dll"
            | "xaudio2_1.dll"
            | "xaudio2_2.dll"
            | "xaudio2_3.dll"
            | "xaudio2_4.dll"
            | "xaudio2_5.dll"
            | "xaudio2_6.dll"
            | "xaudio2_7.dll"
    ) {
        return "xaudio2_9redist.dll".into();
    }
    if n == "mediadecoders.windowsdesktop.dll" {
        return "mediadecoders_windowsdesktop.dll".into();
    }
    if n == "cohtml.windowsdesktop.dll" {
        return "cohtml_windowsdesktop.dll".into();
    }
    if n == "vulkan-1.dll" {
        return "vulkan_1.dll".into();
    }
    // SDKs 33 through 39 have their own legacy spellings and return D3D10
    // reflection interfaces. The modern entry points start at SDK 40.
    if matches!(
        n.as_str(),
        "d3dcompiler_40.dll"
            | "d3dcompiler_41.dll"
            | "d3dcompiler_42.dll"
            | "d3dcompiler_43.dll"
            | "d3dcompiler_46.dll"
    ) {
        return "d3dcompiler_47.dll".into();
    }
    if n == "mono-2.0-bdwgc.dll" || n == "mono.dll" || n == "mono-2.0-sgen.dll" {
        return "mono_2_0_bdwgc.dll".into();
    }
    if n == "mscoreei.dll" {
        return "mscoree.dll".into();
    }
    if n == "clr.dll" || n == "mscorwks.dll" {
        return "coreclr.dll".into();
    }
    if n == "steam_api.dll" {
        return "steam_api64.dll".into();
    }
    if n == "dstoragecore.dll" {
        return "dstorage.dll".into();
    }
    if n == "nvapi.dll" {
        return "nvapi64.dll".into();
    }
    if n == "_nvngx.dll" || n == "nvngx_dlssg.dll" || n == "nvngx_dlssd.dll" {
        return "nvngx_dlss.dll".into();
    }
    if n == "libxess_dx12.dll" {
        return "libxess.dll".into();
    }
    if n == "fmod64.dll" || n == "fmodstudio.dll" || n == "fmodstudio64.dll" {
        return "fmod.dll".into();
    }
    if n.starts_with("oo2core_") && n.ends_with(".dll") {
        return "oo2core_9_win64.dll".into();
    }
    if n == "tbb12.dll" || n == "tbb.dll" {
        return "tbbmalloc.dll".into();
    }
    if n == "libzstd.dll" {
        return "zstd.dll".into();
    }
    if n == "ffx_fsr3_x64.dll" || n == "ffx_fsr2_api_x64.dll" || n == "amd_fidelityfx_dx12.dll" {
        return "amd_fidelityfx_loader_dx12.dll".into();
    }
    if n == "shfolder.dll" {
        return "shell32.dll".into();
    }
    if n == "cfgmgr32.dll" {
        return "setupapi.dll".into();
    }
    if n == "nvlowlatencyvk.dll" {
        return "vulkan_1.dll".into();
    }
    if n == "sensapi.dll" {
        return "winhttp.dll".into();
    }
    if n == "sechost.dll" || n == "cryptdll.dll" || n == "wmi.dll" {
        return "advapi32.dll".into();
    }
    if n == "rsabase.dll" {
        return "rsaenh.dll".into();
    }
    if n == "bcryptprimitives.dll" {
        return "bcrypt.dll".into();
    }
    if n == "sspicli.dll" || n == "security.dll" {
        return "secur32.dll".into();
    }
    if n == "binkw64.dll" {
        return "bink2w64.dll".into();
    }
    if n == "ncryptsslp.dll" {
        return "ncrypt.dll".into();
    }
    if n == "x3daudio1_6.dll"
        || n == "x3daudio1_5.dll"
        || n == "x3daudio1_4.dll"
        || n == "x3daudio1_3.dll"
        || n == "x3daudio1_2.dll"
        || n == "x3daudio1_1.dll"
        || n == "x3daudio1_0.dll"
    {
        return "x3daudio1_7.dll".into();
    }
    if n == "xapofx1_4.dll"
        || n == "xapofx1_3.dll"
        || n == "xapofx1_2.dll"
        || n == "xapofx1_1.dll"
    {
        return "xapofx1_5.dll".into();
    }
    if n == "sppc.dll" || n == "slwga.dll" {
        return "slc.dll".into();
    }
    // D3DX providers have per-release version checks and export directories.
    // Only their compatible names are shared through d3dx_forwards.
    if matches!(
        n.as_str(),
        "xactengine2_0.dll"
            | "xactengine2_1.dll"
            | "xactengine2_2.dll"
            | "xactengine2_3.dll"
            | "xactengine2_4.dll"
            | "xactengine2_5.dll"
            | "xactengine2_6.dll"
            | "xactengine2_7.dll"
            | "xactengine2_8.dll"
            | "xactengine2_9.dll"
            | "xactengine2_10.dll"
            | "xactengine3_0.dll"
            | "xactengine3_1.dll"
            | "xactengine3_2.dll"
            | "xactengine3_3.dll"
            | "xactengine3_4.dll"
            | "xactengine3_5.dll"
            | "xactengine3_6.dll"
    ) {
        return "xactengine3_7.dll".into();
    }
    if matches!(
        n.as_str(),
        "vcomp.dll"
            | "vcomp90.dll"
            | "vcomp100.dll"
            | "vcomp110.dll"
            | "vcomp120.dll"
            | "vcomp140d.dll"
    ) {
        return "vcomp140.dll".into();
    }
    if n == "msvcp140_1d.dll" {
        return "msvcp140_1.dll".into();
    }
    if n == "msvcp140_2d.dll" {
        return "msvcp140_2.dll".into();
    }
    if n == "msvcp140_atomic_waitd.dll" {
        return "msvcp140_atomic_wait.dll".into();
    }
    if n == "concrt140d.dll" {
        return "concrt140.dll".into();
    }
    if n == "dplay.dll" {
        return "dplayx.dll".into();
    }
    if matches!(
        n.as_str(),
        "netutils.dll"
            | "wkscli.dll"
            | "srvcli.dll"
            | "samcli.dll"
            | "logoncli.dll"
            | "davclnt.dll"
    ) {
        return "netapi32.dll".into();
    }
    if n == "iertutil.dll" {
        return "urlmon.dll".into();
    }
    if n == "bthprops.cpl" {
        return "bluetoothapis.dll".into();
    }
    if n == "d3d9on12.dll" {
        return "d3d9.dll".into();
    }
    if n == "msvideo.dll" {
        return "msvfw32.dll".into();
    }
    if n == "wmvcore2.dll" {
        return "wmvcore.dll".into();
    }
    if n == "bcp47mrm.dll" {
        return "bcp47langs.dll".into();
    }
    if n == "icuin.dll" || n == "icuuc.dll" {
        return "icu.dll".into();
    }
    if n == "sqlite3.dll" {
        return "winsqlite3.dll".into();
    }
    if n == "msado28.dll" || n == "msado60.dll" {
        return "msado15.dll".into();
    }
    if n == "wbemcore.dll" {
        return "wbemprox.dll".into();
    }
    if n == "icmp.dll" {
        return "iphlpapi.dll".into();
    }
    if n == "vccorlib140d.dll" || n == "vccorlib140_app.dll" {
        return "vccorlib140.dll".into();
    }
    // Separate versioned providers preserve their different object layouts.
    // Only the Store build forwards to VC12.
    if n == "msvcp120_app.dll" {
        return "msvcp120.dll".into();
    }
    // These legacy compatibility spellings use the pre-VC8 CRT data
    // layout. A VC12 __pioinfo entry is 88 bytes instead of 56 bytes.
    if matches!(n.as_str(), "msvcr70.dll" | "msvcr71.dll" | "msvcrt40.dll" | "msvcrtd.dll") {
        return "msvcrt.dll".into();
    }
    if matches!(n.as_str(), "msvcr120_app.dll" | "msvcr120_clr0400.dll") {
        return "msvcr120.dll".into();
    }
    if n == "msvcrt20.dll" {
        return "crtdll.dll".into();
    }
    if n == "npcap.dll" {
        return "wpcap.dll".into();
    }
    if n == "jscript9.dll" || n == "chakracore.dll" {
        return "chakra.dll".into();
    }
    if n == "mshtml.tlb" {
        return "mshtml.dll".into();
    }
    if n == "winspool.drv" {
        return "winspool_drv.dll".into();
    }
    if n == "tzres.dll.mui" {
        return "tzres.dll".into();
    }
    if n == "twain_32.dll" {
        return "twaindsm.dll".into();
    }
    match n.as_str() {
        "imaadp32.acm" => return "imaadp32_acm.dll".into(),
        "msadp32.acm" => return "msadp32_acm.dll".into(),
        "msg711.acm" => return "msg711_acm.dll".into(),
        "msgsm32.acm" => return "msgsm32_acm.dll".into(),
        "l3codeca.acm" => return "l3codeca_acm.dll".into(),
        "l3codecx.ax" => return "l3codecx_ax.dll".into(),
        "ksproxy.ax" => return "ksproxy_ax.dll".into(),
        _ => {}
    }
    match n.as_str() {
        "windows.applicationmodel.dll" => return "windows_applicationmodel.dll".into(),
        "windows.devices.bluetooth.dll" => return "windows_devices_bluetooth.dll".into(),
        "windows.devices.enumeration.dll" => return "windows_devices_enumeration.dll".into(),
        "windows.devices.radios.dll" => return "windows_devices_radios.dll".into(),
        "windows.devices.usb.dll" => return "windows_devices_usb.dll".into(),
        "windows.gaming.input.dll" => return "windows_gaming_input.dll".into(),
        "windows.gaming.ui.gamebar.dll" => return "windows_gaming_ui_gamebar.dll".into(),
        "windows.globalization.dll" => return "windows_globalization.dll".into(),
        "windows.graphics.dll" => return "windows_graphics.dll".into(),
        "windows.media.dll" => return "windows_media.dll".into(),
        "windows.media.devices.dll" => return "windows_media_devices.dll".into(),
        "windows.media.mediacontrol.dll" => return "windows_media_mediacontrol.dll".into(),
        "windows.media.playback.backgroundmediaplayer.dll" => {
            return "windows_media_playback_backgroundmediaplayer.dll".into()
        }
        "windows.media.playback.mediaplayer.dll" => {
            return "windows_media_playback_mediaplayer.dll".into()
        }
        "windows.media.speech.dll" => return "windows_media_speech.dll".into(),
        "windows.networking.dll" => return "windows_networking.dll".into(),
        "windows.networking.connectivity.dll" => return "windows_networking_connectivity.dll".into(),
        "windows.networking.hostname.dll" => return "windows_networking_hostname.dll".into(),
        "windows.perception.stub.dll" => return "windows_perception_stub.dll".into(),
        "windows.security.authentication.onlineid.dll" => {
            return "windows_security_authentication_onlineid.dll".into()
        }
        "windows.security.credentials.ui.userconsentverifier.dll" => {
            return "windows_security_credentials_ui_userconsentverifier.dll".into()
        }
        "windows.storage.dll" => return "windows_storage.dll".into(),
        "windows.storage.applicationdata.dll" => {
            return "windows_storage_applicationdata.dll".into()
        }
        "windows.system.profile.systemid.dll" => {
            return "windows_system_profile_systemid.dll".into()
        }
        "windows.system.profile.systemmanufacturers.dll" => {
            return "windows_system_profile_systemmanufacturers.dll".into()
        }
        "windows.ui.dll" => return "windows_ui.dll".into(),
        "windows.ui.core.textinput.dll" => return "windows_ui_core_textinput.dll".into(),
        "windows.ui.xaml.dll" => return "windows_ui_xaml.dll".into(),
        "windows.web.dll" => return "windows_web.dll".into(),
        "twinapi.appcore.dll" => return "twinapi_appcore.dll".into(),
        _ => {}
    }
    n
}

/// Game-dir DLLs replaced by native ARM64 builtins by default (when a builtin exists).
///
/// Matches `crates/port-loader/src/loader.rs::BUILTIN_OVERRIDES` 1:1.
pub const DEFAULT_BUILTIN_OVERRIDES: &[&str] = &[
    "d3d12.dll",
    "d3d12core.dll",
    "sl.interposer.dll",
    "eossdk-win64-shipping.dll",
    "steam_api64.dll",
    "steam_api.dll",
    "dstorage.dll",
    "dstoragecore.dll",
    "nvapi64.dll",
    "nvapi.dll",
    "amd_ags_x64.dll",
    "nvngx_dlss.dll",
    "_nvngx.dll",
    "nvngx_dlssg.dll",
    "nvngx_dlssd.dll",
    "libxess.dll",
    "libxess_dx12.dll",
    "libxess_dx11.dll",
    "bink2w64.dll",
    "mediadecoders.windowsdesktop.dll",
    "tbb12.dll",
    "tbb.dll",
    "tbbmalloc.dll",
    "lz4.dll",
    "gameinput.dll",
    "mscoree.dll",
    "hostfxr.dll",
    "coreclr.dll",
    "mono-2.0-bdwgc.dll",
    "libcurl.dll",
    "zlib1.dll",
    "v8_zlib.dll",
    "amd_fidelityfx_loader_dx12.dll",
    "cohtml_icuuc.dll",
    "xaudio2_9redist.dll",
    "nri.dll",
    "nvcloth_x64.dll",
    "libprotobuf.dll",
];

/// Routing directive for a single Windows DLL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DllRoute {
    /// Serve from a native ARM64 builtin (optionally redirecting to a specific provider DLL).
    Builtin { provider: Option<String> },
    /// Load the game-dir PE DLL via x86-runtime if present; fall back to builtin if absent.
    Guest,
    /// Strictly require loading the game-dir PE DLL; never fall back to a builtin.
    GuestOnly,
    /// Refuse to load this DLL (emulates module-not-found / disabled feature).
    Disabled,
    /// Redirect lookup to another DLL name before resolving routing/canonical target.
    Alias(String),
}

impl DllRoute {
    /// Parse a route string from `game.toml` or `PORT_BUILTIN_OVERRIDES`.
    pub fn parse(raw: &str) -> Option<Self> {
        let s = raw.trim();
        if s.is_empty() {
            return None;
        }
        if let Some((prefix, rest)) = s.split_once(':') {
            let target = rest.trim();
            if target.is_empty() {
                return None;
            }
            if prefix.eq_ignore_ascii_case("builtin") {
                return Some(Self::Builtin {
                    provider: Some(pe_image::normalize_dll_name(target)),
                });
            }
            if prefix.eq_ignore_ascii_case("alias") {
                return Some(Self::Alias(pe_image::normalize_dll_name(target)));
            }
            return None;
        }
        match s.to_ascii_lowercase().as_str() {
            "builtin" => Some(Self::Builtin { provider: None }),
            "guest" | "pe" | "jit" | "fallback" => Some(Self::Guest),
            "guest-only" | "strict-guest" => Some(Self::GuestOnly),
            "disabled" | "deny" | "block" => Some(Self::Disabled),
            _ => None,
        }
    }

    /// Serialize this route back to its canonical TOML string representation.
    pub fn to_toml_value(&self) -> String {
        match self {
            Self::Builtin { provider: None } => "builtin".to_string(),
            Self::Builtin { provider: Some(p) } => format!("builtin:{p}"),
            Self::Guest => "guest".to_string(),
            Self::GuestOnly => "guest-only".to_string(),
            Self::Disabled => "disabled".to_string(),
            Self::Alias(target) => format!("alias:{target}"),
        }
    }
}

/// Resolved per-DLL routing policy across all configuration layers.
#[derive(Debug, Clone, Default)]
pub struct DllRoutingTable {
    routes: BTreeMap<String, DllRoute>,
    force_all_builtins: bool,
    disable_all_builtin_overrides: bool,
}

impl DllRoutingTable {
    /// Construct the default routing table seeded with [`DEFAULT_BUILTIN_OVERRIDES`].
    pub fn new() -> Self {
        let mut routes = BTreeMap::new();
        for &dll in DEFAULT_BUILTIN_OVERRIDES {
            routes.insert(dll.to_string(), DllRoute::Builtin { provider: None });
        }
        Self {
            routes,
            force_all_builtins: false,
            disable_all_builtin_overrides: false,
        }
    }

    /// Construct a routing table from defaults plus a legacy `PORT_BUILTIN_OVERRIDES` CSV spec.
    pub fn from_legacy_override_spec(extra: Option<&str>) -> Self {
        let mut table = Self::new();
        if let Some(spec) = extra {
            table.apply_override_spec(spec);
        }
        table
    }

    /// Construct a routing table by layering configuration in strict precedence order:
    /// 1. [`DEFAULT_BUILTIN_OVERRIDES`]
    /// 2. `plugin_defaults` (`(dll, route_str)` pairs)
    /// 3. `manifest.builtin_overrides` (legacy CSV spec)
    /// 4. `manifest.middleware` (`[middleware.*]` selections with explicit `mode`)
    /// 5. `manifest.dlls` (explicit per-DLL `[dlls]` overrides)
    /// 6. `env_override` (`PORT_BUILTIN_OVERRIDES` / `AW2_BUILTIN_OVERRIDES`)
    pub fn from_manifest(
        manifest: &GameManifest,
        plugin_defaults: &[(&str, &str)],
        env_override: Option<&str>,
    ) -> Self {
        let mut table = Self::new();

        // Layer 1 (custom): plugin defaults
        for &(dll, route_str) in plugin_defaults {
            if let Some(route) = DllRoute::parse(route_str) {
                table
                    .routes
                    .insert(pe_image::normalize_dll_name(dll), route);
            }
        }

        // Layer 2: legacy manifest.builtin_overrides
        if let Some(spec) = manifest.builtin_overrides.as_deref() {
            table.apply_override_spec(spec);
        }

        // Layer 3: [middleware.*]
        for (family_id, sel) in &manifest.middleware {
            let Some(route) = sel.mode.as_ref() else {
                continue;
            };
            if let Some(ver) = sel.version.as_deref() {
                if let Some(spec) = middleware::find_version(family_id, ver) {
                    for &dll in spec.dlls {
                        table.routes.insert(dll.to_string(), route.clone());
                    }
                    continue;
                }
            }
            if let Some(family) = middleware::find_family(family_id) {
                for dll in middleware::family_all_dlls(family) {
                    table.routes.insert(dll.to_string(), route.clone());
                }
            }
        }

        // Layer 3.5: [native_modules."<dll>"] defaults to Builtin routing (overridable by [dlls] / env)
        for dll in manifest.native_modules.keys() {
            table.routes.insert(
                pe_image::normalize_dll_name(dll),
                DllRoute::Builtin { provider: None },
            );
        }

        // Layer 4: explicit per-DLL [dlls] overrides
        for (dll, route) in &manifest.dlls {
            table
                .routes
                .insert(pe_image::normalize_dll_name(dll), route.clone());
        }

        // Layer 5 (highest): environment variable override
        if let Some(spec) = env_override {
            table.apply_override_spec(spec);
        }

        table
    }

    fn apply_override_spec(&mut self, spec: &str) {
        let trimmed = spec.trim();
        if trimmed.is_empty() {
            return;
        }
        if trimmed == "0"
            || trimmed.eq_ignore_ascii_case("none")
            || trimmed.eq_ignore_ascii_case("false")
        {
            self.disable_all_builtin_overrides = true;
            self.force_all_builtins = false;
            self.routes
                .retain(|_, r| !matches!(r, DllRoute::Builtin { .. }));
            return;
        }
        if trimmed == "1" || trimmed.eq_ignore_ascii_case("all") {
            self.force_all_builtins = true;
            self.disable_all_builtin_overrides = false;
            self.routes
                .retain(|_, r| !matches!(r, DllRoute::Guest | DllRoute::GuestOnly));
            return;
        }
        for tok in trimmed.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            if let Some((lhs, rhs)) = tok.split_once('=') {
                let dll = pe_image::normalize_dll_name(lhs.trim());
                if let Some(route) = DllRoute::parse(rhs.trim()) {
                    self.routes.insert(dll, route);
                }
            } else if let Some(neg) = tok.strip_prefix('-').or_else(|| tok.strip_prefix('!')) {
                let dll = pe_image::normalize_dll_name(neg.trim());
                self.routes.insert(dll, DllRoute::Guest);
            } else {
                let dll = pe_image::normalize_dll_name(tok);
                self.routes
                    .insert(dll, DllRoute::Builtin { provider: None });
            }
        }
    }

    /// Look up the effective [`DllRoute`] for `dll_name`.
    pub fn route(&self, dll_name: &str) -> DllRoute {
        let norm = pe_image::normalize_dll_name(dll_name);
        if let Some(r) = self.routes.get(&norm) {
            return r.clone();
        }
        if self.force_all_builtins {
            return DllRoute::Builtin { provider: None };
        }
        DllRoute::Guest
    }

    /// True if `dll_name` should be overridden by a native ARM64 builtin even when present in game-dir.
    pub fn is_builtin_override(&self, dll_name: &str) -> bool {
        matches!(self.route(dll_name), DllRoute::Builtin { .. })
    }

    /// True if `dll_name` is explicitly blocked from loading.
    pub fn is_disabled(&self, dll_name: &str) -> bool {
        matches!(self.route(dll_name), DllRoute::Disabled)
    }

    /// True if `dll_name` must come strictly from game-dir PE with no builtin fallback.
    pub fn is_guest_only(&self, dll_name: &str) -> bool {
        matches!(self.route(dll_name), DllRoute::GuestOnly)
    }

    /// Resolve the canonical target DLL name, following up to 4 `Alias` hops and honoring
    /// `Builtin { provider: Some(...) }` redirections.
    pub fn resolve_target_dll(&self, dll_name: &str) -> String {
        let mut current = pe_image::normalize_dll_name(dll_name);
        for _ in 0..4 {
            match self.routes.get(&current) {
                Some(DllRoute::Alias(target)) => {
                    current = target.clone();
                }
                Some(DllRoute::Builtin { provider: Some(p) }) => {
                    return canonical_dll(p);
                }
                _ => break,
            }
        }
        if let Some(DllRoute::Builtin { provider: Some(p) }) = self.routes.get(&current) {
            return canonical_dll(p);
        }
        canonical_dll(&current)
    }

    /// Return all DLLs explicitly routed `Guest` or `GuestOnly` in this table.
    pub fn guest_protected_dlls(&self) -> BTreeSet<String> {
        self.routes
            .iter()
            .filter_map(|(k, v)| match v {
                DllRoute::Guest | DllRoute::GuestOnly => Some(k.clone()),
                _ => None,
            })
            .collect()
    }

    /// Inspect the explicit per-DLL routing map.
    pub fn routes(&self) -> &BTreeMap<String, DllRoute> {
        &self.routes
    }

    /// True when `"1"` / `"all"` forced all unrouted DLLs to builtins.
    pub fn force_all_builtins(&self) -> bool {
        self.force_all_builtins
    }

    /// True when `"0"` / `"none"` / `"false"` cleared builtin overrides.
    pub fn disable_all_builtin_overrides(&self) -> bool {
        self.disable_all_builtin_overrides
    }

    /// Decide whether a PC `.dll` file can be safely stripped on Apple Silicon during
    /// bundle storage optimization.
    ///
    /// Exact parity with `port-factory/src/storage_opt.rs::should_strip_pc_dll`'s
    /// `EXACT_STRIP` and `PREFIX_STRIP` lists, while also respecting `keep_dlls`,
    /// preserving any DLL routed `Guest` / `GuestOnly` in `self`, and stripping any
    /// DLL routed `Disabled`.
    pub fn should_strip_pc_dll(&self, file_name: &str, keep_dlls: &BTreeSet<String>) -> bool {
        let lower = file_name.to_ascii_lowercase();
        if !lower.ends_with(".dll") {
            return false;
        }
        if keep_dlls.contains(&lower)
            || keep_dlls.iter().any(|k| k.eq_ignore_ascii_case(&lower))
        {
            return false;
        }

        match self.routes.get(&lower) {
            Some(DllRoute::Guest | DllRoute::GuestOnly) => return false,
            Some(DllRoute::Disabled) => return true,
            _ => {}
        }

        // Exact PC-only GPU vendor / debug / runtime-builtin-superseded DLLs.
        const EXACT_STRIP: &[&str] = &[
            "d3d12.dll",
            "d3d12core.dll",
            "d3d12sdklayers.dll",
            "dxcompiler.dll",
            "dxil.dll",
            "dstorage.dll",
            "dstoragecore.dll",
            "nrd.dll",
            "nri.dll",
            "nv_cluster_builder.dll",
            "nvapi64.dll",
            "nvcuda.dll",
            "opencl.dll",
            "bink2w64.dll",
            "eossdk-win64-shipping.dll",
            "xaudio2_9redist.dll",
            "libcurl.dll",
            "libprotobuf.dll",
            "zlib1.dll",
            "v8_zlib.dll",
            "nvcloth_x64.dll",
            "apex_clothing_x64.dll",
            "apexframework_x64.dll",
        ];
        if EXACT_STRIP.contains(&lower.as_str()) {
            return true;
        }

        // Prefix families for NVIDIA DLSS/Streamline/NVTX, AMD FSR/AGS, Razer Chroma, D3DCompiler.
        const PREFIX_STRIP: &[&str] = &[
            "nvngx_",
            "sl.",
            "nvtoolsext",
            "amd_fidelityfx_",
            "amd_ags_",
            "cchromaeditorlibrary",
            "d3dcompiler_",
        ];
        PREFIX_STRIP.iter().any(|p| lower.starts_with(p))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ordinal_keys_require_the_matching_slot_and_canonical_decimal() {
        assert!(ordinal_only_key("#179", Some(179)));
        assert!(!ordinal_only_key("#179", None));
        assert!(!ordinal_only_key("#179", Some(178)));
        assert!(!ordinal_only_key("#0", Some(0)));
        for spelling in ["179", "#0179", "#+179", "#179x", "#", "#65536"] {
            assert!(!ordinal_only_key(spelling, Some(179)));
        }
    }

    #[test]
    fn canonical_dll_parity() {
        // API sets & Windows core forwarders
        assert_eq!(canonical_dll("api-ms-win-crt-runtime-l1-1-0.dll"), "ucrtbase.dll");
        assert_eq!(canonical_dll("api-ms-win-core-registry-l1-1-0.dll"), "advapi32.dll");
        assert_eq!(canonical_dll("api-ms-win-service-core-l1-1-0.dll"), "advapi32.dll");
        assert_eq!(canonical_dll("api-ms-win-eventing-provider-l1-1-0.dll"), "advapi32.dll");
        assert_eq!(canonical_dll("api-ms-win-security-base-l1-1-0.dll"), "advapi32.dll");
        assert_eq!(canonical_dll("api-ms-win-core-com-l1-1-0.dll"), "ole32.dll");
        assert_eq!(canonical_dll("api-ms-win-core-winrt-l1-1-0.dll"), "ole32.dll");
        assert_eq!(canonical_dll("api-ms-win-core-version-l1-1-0.dll"), "version.dll");
        assert_eq!(canonical_dll("api-ms-win-shcore-scaling-l1-1-1.dll"), "shcore.dll");
        assert_eq!(canonical_dll("api-ms-win-shcore-stream-l1-1-0"), "shcore.dll");
        assert_eq!(canonical_dll("SHCORE"), "shcore.dll");
        assert_eq!(canonical_dll("api-ms-win-downlevel-shlwapi-l2-1-0"), "shcore.dll");
        assert_eq!(canonical_dll("api-ms-win-core-synch-l1-2-0.dll"), "kernel32.dll");
        assert_eq!(canonical_dll("api-ms-win-appmodel-runtime-l1-1-0.dll"), "kernel32.dll");
        assert_eq!(canonical_dll("KernelBase.dll"), "kernelbase.dll");
        assert_eq!(canonical_dll("PSAPI.DLL"), "psapi.dll");
        assert_eq!(canonical_dll("ext-ms-win-ntuser-window-l1-1-0.dll"), "user32.dll");
        assert_eq!(canonical_dll("ext-ms-win-ntuser-window-l99-1-0.dll"), "ext-ms-win-ntuser-window-l99-1-0.dll");
        assert_eq!(canonical_dll("api-ms-win-devices-config-l1-1-1.dll"), "setupapi.dll");
        assert_eq!(canonical_dll("cfgmgr32.dll"), "setupapi.dll");

        // Middleware & aliases
        assert_eq!(canonical_dll("ext-ms-win-gaming-xinput-l1-1-0"), "xinputuap.dll");
        assert_eq!(canonical_dll("EXT-MS-WIN-GDI-GDIPLUS-L1-1-3.DLL"), "gdiplus.dll");
        assert_eq!(canonical_dll("ext-ms-win-dx-dinput8-l1-1-0"), "dinput8.dll");
        assert_eq!(canonical_dll("api-ms-win-mm-misc-l1-1-0"), "winmm.dll");
        assert_eq!(canonical_dll("api-ms-win-deprecated-apis-advapi-l1-1-0"), "api-ms-win-deprecated-apis-advapi-l1-1-0.dll");
        assert_eq!(canonical_dll("xinput1_3.dll"), "xinput1_3.dll");
        assert_eq!(canonical_dll("xinput9_1_0.dll"), "xinput9_1_0.dll");
        assert_eq!(canonical_dll("xaudio2_7.dll"), "xaudio2_9redist.dll");
        // These DLLs share handlers but have distinct ordinal tables.
        for dll in ["xaudio2_8.dll", "xaudio2_9.dll", "wsock32.dll", "odbccu32.dll"] {
            assert_eq!(canonical_dll(&dll.to_ascii_uppercase()), dll);
        }
        assert_eq!(canonical_dll("MediaDecoders.WindowsDesktop.dll"), "mediadecoders_windowsdesktop.dll");
        assert_eq!(canonical_dll("cohtml.WindowsDesktop.dll"), "cohtml_windowsdesktop.dll");
        assert_eq!(canonical_dll("vulkan-1.dll"), "vulkan_1.dll");
        assert_eq!(canonical_dll("nvlowlatencyvk.dll"), "vulkan_1.dll");
        assert_eq!(canonical_dll("d3dcompiler_43.dll"), "d3dcompiler_47.dll");
        assert_eq!(canonical_dll("mono-2.0-bdwgc.dll"), "mono_2_0_bdwgc.dll");
        assert_eq!(canonical_dll("mscoreei.dll"), "mscoree.dll");
        assert_eq!(canonical_dll("clr.dll"), "coreclr.dll");
        assert_eq!(canonical_dll("steam_api.dll"), "steam_api64.dll");
        assert_eq!(canonical_dll("dstoragecore.dll"), "dstorage.dll");
        assert_eq!(canonical_dll("nvapi.dll"), "nvapi64.dll");
        assert_eq!(canonical_dll("_nvngx.dll"), "nvngx_dlss.dll");
        assert_eq!(canonical_dll("nvngx_dlssg.dll"), "nvngx_dlss.dll");
        assert_eq!(canonical_dll("libxess_dx12.dll"), "libxess.dll");
        assert_eq!(canonical_dll("fmodstudio64.dll"), "fmod.dll");
        assert_eq!(canonical_dll("oo2core_7_win64.dll"), "oo2core_9_win64.dll");
        assert_eq!(canonical_dll("tbb12.dll"), "tbbmalloc.dll");
        assert_eq!(canonical_dll("libzstd.dll"), "zstd.dll");
        assert_eq!(canonical_dll("ffx_fsr3_x64.dll"), "amd_fidelityfx_loader_dx12.dll");
        assert_eq!(canonical_dll("shlwapi.dll"), "shlwapi.dll");
        assert_eq!(canonical_dll("comctl32.dll"), "comctl32.dll");
        assert_eq!(canonical_dll("ext-ms-win-shell-comctl32-da-l1-1-0"), "comctl32.dll");
        assert_eq!(canonical_dll("ext-ms-win-wrp-sfc-l1-1-0"), "sfc.dll");
        assert_eq!(canonical_dll("wininet.dll"), "wininet.dll");
        assert_eq!(canonical_dll("userenv.dll"), "userenv.dll");
        assert_eq!(canonical_dll("sspicli.dll"), "secur32.dll");
        assert_eq!(canonical_dll("security.dll"), "secur32.dll");
        assert_eq!(canonical_dll("binkw64.dll"), "bink2w64.dll");
        assert_eq!(canonical_dll("api-ms-win-security-dpapi-l1-1-0.dll"), "dpapi.dll");
        assert_eq!(canonical_dll("api-ms-win-core-dpapi-l1-1-0.dll"), "dpapi.dll");
        assert_eq!(canonical_dll("ext-ms-win-security-credui-l1-1-0.dll"), "credui.dll");
        assert_eq!(canonical_dll("ext-ms-win-security-cryptui-l1-1-0.dll"), "cryptui.dll");
        assert_eq!(canonical_dll("ncryptsslp.dll"), "ncrypt.dll");
        for ver in 0..=6 {
            assert_eq!(canonical_dll(&format!("x3daudio1_{ver}.dll")), "x3daudio1_7.dll");
        }
        for ver in 1..=4 {
            assert_eq!(canonical_dll(&format!("xapofx1_{ver}.dll")), "xapofx1_5.dll");
        }
        assert_eq!(canonical_dll("sppc.dll"), "slc.dll");
        assert_eq!(canonical_dll("slwga.dll"), "slc.dll");
        for ver in 24..=42 {
            assert_eq!(canonical_dll(&format!("D3DX9_{ver}")), format!("d3dx9_{ver}.dll"));
        }
        for ver in 33..=42 {
            assert_eq!(canonical_dll(&format!("d3dx10_{ver}.dll")), format!("d3dx10_{ver}.dll"));
        }
        for ver in 33..=39 {
            assert_eq!(canonical_dll(&format!("D3DCompiler_{ver}")), format!("d3dcompiler_{ver}.dll"));
        }
        for ver in 40..=42 {
            assert_eq!(canonical_dll(&format!("d3dcompiler_{ver}.dll")), "d3dcompiler_47.dll");
        }
        assert_eq!(canonical_dll("d3dx11_42.dll"), "d3dx11_42.dll");
        for ver in 0..=10 {
            assert_eq!(canonical_dll(&format!("xactengine2_{ver}.dll")), "xactengine3_7.dll");
        }
        for ver in 0..=6 {
            assert_eq!(canonical_dll(&format!("xactengine3_{ver}.dll")), "xactengine3_7.dll");
            assert_eq!(canonical_dll(&format!("xaudio2_{ver}.dll")), "xaudio2_9redist.dll");
        }
        assert_eq!(canonical_dll("xinputuap.dll"), "xinputuap.dll");
        for v in ["vcomp.dll", "vcomp90.dll", "vcomp100.dll", "vcomp110.dll", "vcomp120.dll", "vcomp140d.dll"] {
            assert_eq!(canonical_dll(v), "vcomp140.dll");
        }
        assert_eq!(canonical_dll("msvcp140_1d.dll"), "msvcp140_1.dll");
        assert_eq!(canonical_dll("msvcp140_2d.dll"), "msvcp140_2.dll");
        assert_eq!(canonical_dll("msvcp140_atomic_waitd.dll"), "msvcp140_atomic_wait.dll");
        assert_eq!(canonical_dll("concrt140d.dll"), "concrt140.dll");
        assert_eq!(canonical_dll("dplay.dll"), "dplayx.dll");
        assert_eq!(canonical_dll("DpnAddr.dll"), "dpnaddr.dll");
        assert_eq!(canonical_dll("DpnLobby.dll"), "dpnlobby.dll");
        for net in ["netutils.dll", "wkscli.dll", "srvcli.dll", "samcli.dll", "logoncli.dll", "davclnt.dll"] {
            assert_eq!(canonical_dll(net), "netapi32.dll");
        }
        assert_eq!(canonical_dll("api-ms-win-ro-typeresolution-l1-1-0.dll"), "wintypes.dll");
        assert_eq!(canonical_dll("iertutil.dll"), "urlmon.dll");
        assert_eq!(canonical_dll("bthprops.cpl"), "bluetoothapis.dll");
        assert_eq!(canonical_dll("d3d9on12.dll"), "d3d9.dll");
        assert_eq!(canonical_dll("msvideo.dll"), "msvfw32.dll");
        assert_eq!(canonical_dll("wmvcore2.dll"), "wmvcore.dll");
        assert_eq!(canonical_dll("shfolder.dll"), "shell32.dll");
        assert_eq!(canonical_dll("lz32.dll"), "kernel32.dll");
        assert_eq!(canonical_dll("mscorwks.dll"), "coreclr.dll");
        assert_eq!(canonical_dll("iprop.dll"), "ole32.dll");
        assert_eq!(canonical_dll("ext-ms-win-profapi-basicprofile-l1-1-0.dll"), "profapi.dll");
        assert_eq!(canonical_dll("ext-ms-win-profapi-appcontainer-l1-1-0.dll"), "profapi.dll");
        assert_eq!(canonical_dll("bcp47mrm.dll"), "bcp47langs.dll");
        assert_eq!(canonical_dll("cryptdll.dll"), "advapi32.dll");
        assert_eq!(canonical_dll("rsabase.dll"), "rsaenh.dll");
        // These providers have different ordinal spaces even where their
        // implementations share WinTrust routines.
        for dll in ["softpub.dll", "mscat32.dll", "sfc.dll", "sfc_os.dll", "tbs.dll", "wintrust.dll"] {
            assert_eq!(canonical_dll(dll), dll);
        }
        assert_eq!(canonical_dll("icuin.dll"), "icu.dll");
        assert_eq!(canonical_dll("icuuc.dll"), "icu.dll");
        assert_eq!(canonical_dll("sqlite3.dll"), "winsqlite3.dll");
        assert_eq!(canonical_dll("msado28.dll"), "msado15.dll");
        assert_eq!(canonical_dll("msado60.dll"), "msado15.dll");
        assert_eq!(canonical_dll("wmi.dll"), "advapi32.dll");
        assert_eq!(canonical_dll("wbemcore.dll"), "wbemprox.dll");
        assert_eq!(canonical_dll("icmp.dll"), "iphlpapi.dll");
        for atl in ["atl80.dll", "atl90.dll", "atl100.dll"] {
            assert_eq!(canonical_dll(atl), atl);
        }
        assert_eq!(canonical_dll("vccorlib140d.dll"), "vccorlib140.dll");
        assert_eq!(canonical_dll("vccorlib140_app.dll"), "vccorlib140.dll");
        for msvcp in [
            "msvcp60.dll",
            "msvcp70.dll",
            "msvcp71.dll",
            "msvcp80.dll",
            "msvcp90.dll",
            "msvcp100.dll",
            "msvcp110.dll",
            "msvcp120.dll",
        ] {
            assert_eq!(canonical_dll(msvcp), msvcp);
        }
        assert_eq!(canonical_dll("msvcp120_app.dll"), "msvcp120.dll");
        for msvcr in ["msvcr80.dll", "msvcr90.dll", "msvcr100.dll", "msvcr110.dll"] {
            assert_eq!(canonical_dll(msvcr), msvcr);
        }
        for msvcr in ["msvcr70.dll", "msvcr71.dll", "msvcrt40.dll", "msvcrtd.dll"] {
            assert_eq!(canonical_dll(msvcr), "msvcrt.dll");
        }
        for msvcr in ["msvcr120_app.dll", "msvcr120_clr0400.dll"] {
            assert_eq!(canonical_dll(msvcr), "msvcr120.dll");
        }
        assert_eq!(canonical_dll("msvcrt20.dll"), "crtdll.dll");
        for (dotted, canonical) in [
            ("windows.devices.bluetooth.dll", "windows_devices_bluetooth.dll"),
            ("windows.devices.enumeration.dll", "windows_devices_enumeration.dll"),
            ("windows.devices.radios.dll", "windows_devices_radios.dll"),
            ("windows.devices.usb.dll", "windows_devices_usb.dll"),
            ("windows.media.dll", "windows_media.dll"),
            ("windows.media.devices.dll", "windows_media_devices.dll"),
            ("windows.media.mediacontrol.dll", "windows_media_mediacontrol.dll"),
            (
                "windows.media.playback.backgroundmediaplayer.dll",
                "windows_media_playback_backgroundmediaplayer.dll",
            ),
            ("windows.media.playback.mediaplayer.dll", "windows_media_playback_mediaplayer.dll"),
            ("windows.media.speech.dll", "windows_media_speech.dll"),
            ("windows.networking.dll", "windows_networking.dll"),
            ("windows.networking.connectivity.dll", "windows_networking_connectivity.dll"),
            ("windows.networking.hostname.dll", "windows_networking_hostname.dll"),
            (
                "windows.security.authentication.onlineid.dll",
                "windows_security_authentication_onlineid.dll",
            ),
            (
                "windows.security.credentials.ui.userconsentverifier.dll",
                "windows_security_credentials_ui_userconsentverifier.dll",
            ),
            ("windows.web.dll", "windows_web.dll"),
            ("windows.applicationmodel.dll", "windows_applicationmodel.dll"),
            ("windows.gaming.input.dll", "windows_gaming_input.dll"),
            ("windows.gaming.ui.gamebar.dll", "windows_gaming_ui_gamebar.dll"),
            ("windows.globalization.dll", "windows_globalization.dll"),
            ("windows.graphics.dll", "windows_graphics.dll"),
            ("windows.storage.dll", "windows_storage.dll"),
            ("windows.storage.applicationdata.dll", "windows_storage_applicationdata.dll"),
            ("windows.system.profile.systemid.dll", "windows_system_profile_systemid.dll"),
            (
                "windows.system.profile.systemmanufacturers.dll",
                "windows_system_profile_systemmanufacturers.dll",
            ),
            ("windows.ui.dll", "windows_ui.dll"),
            ("windows.ui.core.textinput.dll", "windows_ui_core_textinput.dll"),
            ("windows.ui.xaml.dll", "windows_ui_xaml.dll"),
            ("windows.perception.stub.dll", "windows_perception_stub.dll"),
            ("twinapi.appcore.dll", "twinapi_appcore.dll"),
        ] {
            assert_eq!(canonical_dll(dotted), canonical);
            assert_eq!(canonical_dll(canonical), canonical);
        }
        assert_eq!(canonical_dll("threadpoolwinrt.dll"), "threadpoolwinrt.dll");
        assert_eq!(
            canonical_dll("ext-ms-win-ntuser-uicontext-ext-l1-1-0.dll"),
            "win32u.dll"
        );
        assert_eq!(canonical_dll("ext-ms-win-gdi-dc-l1-2-0.dll"), "win32u.dll");
        assert_eq!(canonical_dll("npcap.dll"), "wpcap.dll");
        assert_eq!(canonical_dll("jscript9.dll"), "chakra.dll");
        assert_eq!(canonical_dll("chakracore.dll"), "chakra.dll");
        assert_eq!(canonical_dll("mshtml.tlb"), "mshtml.dll");
        assert_eq!(canonical_dll("shdocvw.dll"), "shdocvw.dll");
        assert_eq!(canonical_dll("winspool.drv"), "winspool_drv.dll");
        assert_eq!(canonical_dll("api-ms-win-eventing-tdh-l1-1-0.dll"), "tdh.dll");
        assert_eq!(canonical_dll("api-ms-win-eventing-tdh-l1-1-1.dll"), "tdh.dll");
        assert_eq!(canonical_dll("api-ms-win-ro-metadata-l1-1-0.dll"), "rometadata.dll");
        assert_eq!(
            canonical_dll("ext-ms-win-cluster-resutils-l1-1-3.dll"),
            "resutils.dll"
        );
        assert_eq!(
            canonical_dll("ext-ms-win-wer-reporting-l1-1-0.dll"),
            "wer.dll"
        );
        assert_eq!(
            canonical_dll("ext-ms-win-wer-reporting-l1-1-3.dll"),
            "wer.dll"
        );
        assert_eq!(canonical_dll("ext-ms-win-wer-wct-l1-1-0.dll"), "wer.dll");
        assert_eq!(canonical_dll("ext-ms-win-dxcore-l1-1-0.dll"), "dxcore.dll");
        assert_eq!(
            canonical_dll("ext-ms-win-dxcore-internal-l1-1-0.dll"),
            "dxcore.dll"
        );
        // WDDM dxgkrnl kernel thunk API sets must NOT be aliased onto user-mode dxcore.dll
        assert_eq!(
            canonical_dll("ext-ms-win-dx-d3dkmt-dxcore-l1-1-0.dll"),
            "ext-ms-win-dx-d3dkmt-dxcore-l1-1-0.dll"
        );
        assert_eq!(
            canonical_dll("ext-ms-win-dx-d3dkmt-dxcore-l1-1-1.dll"),
            "ext-ms-win-dx-d3dkmt-dxcore-l1-1-1.dll"
        );
        assert_eq!(
            canonical_dll("ext-ms-win-dx-d3dkmt-dxcore-l1-1-5.dll"),
            "ext-ms-win-dx-d3dkmt-dxcore-l1-1-5.dll"
        );
        assert_eq!(canonical_dll("tzres.dll.mui"), "tzres.dll");
        assert_eq!(canonical_dll("twain_32.dll"), "twaindsm.dll");
        for (alias, canonical) in [
            ("imaadp32.acm", "imaadp32_acm.dll"),
            ("msadp32.acm", "msadp32_acm.dll"),
            ("msg711.acm", "msg711_acm.dll"),
            ("msgsm32.acm", "msgsm32_acm.dll"),
            ("l3codeca.acm", "l3codeca_acm.dll"),
            ("l3codecx.ax", "l3codecx_ax.dll"),
            ("ksproxy.ax", "ksproxy_ax.dll"),
        ] {
            assert_eq!(canonical_dll(alias), canonical);
            assert_eq!(canonical_dll(canonical), canonical);
        }

        // DLLs that MUST keep their own names
        for own in [
            "libxess.dll",
            "libxess_dx11.dll",
            "openal32.dll",
            "tbbmalloc.dll",
            "zstd.dll",
            "lz4.dll",
            "physx3_x64.dll",
            "physx3common_x64.dll",
            "physx3cooking_x64.dll",
            "pxfoundation_x64.dll",
            "physx_64.dll",
            "physxcommon_64.dll",
            "physxcooking_64.dll",
            "physxfoundation_64.dll",
            "windowscodecs.dll",
            "ncrypt.dll",
            "dpapi.dll",
            "cryptnet.dll",
            "cryptui.dll",
            "credui.dll",
            "x3daudio1_7.dll",
            "xapofx1_5.dll",
            "msacm32.dll",
            "ksuser.dll",
            "rtworkq.dll",
            "wtsapi32.dll",
            "wer.dll",
            "wevtapi.dll",
            "cabinet.dll",
            "rstrtmgr.dll",
            "ktmw32.dll",
            "slc.dll",
            "dxcore.dll",
            "dcomp.dll",
            "dxva2.dll",
            "mscms.dll",
            "usp10.dll",
            "dnsapi.dll",
            "netapi32.dll",
            "mpr.dll",
            "nsi.dll",
            "dhcpcsvc.dll",
            "combase.dll",
            "wintypes.dll",
            "propsys.dll",
            "xmllite.dll",
            "urlmon.dll",
            "msvcp140_1.dll",
            "msvcp140_2.dll",
            "msvcp140_atomic_wait.dll",
            "concrt140.dll",
            "vcomp140.dll",
            "oleacc.dll",
            "uiautomationcore.dll",
            "bluetoothapis.dll",
            "wlanapi.dll",
            "d3d12core.dll",
            "d3d10core.dll",
            "d3d10.dll",
            "d3d10_1.dll",
            "d3d9.dll",
            "d3d8.dll",
            "ddraw.dll",
            "ddrawex.dll",
            "d3dx9_43.dll",
            "d3dx10_43.dll",
            "d3dx11_43.dll",
            "d3drm.dll",
            "d3dxof.dll",
            "dxdiagn.dll",
            "opengl32.dll",
            "glu32.dll",
            "dinput.dll",
            "graphicscapture.dll",
            "directmanipulation.dll",
            "ninput.dll",
            "quartz.dll",
            "devenum.dll",
            "qcap.dll",
            "qedit.dll",
            "qasf.dll",
            "qdvd.dll",
            "msvfw32.dll",
            "avicap32.dll",
            "amstream.dll",
            "mciavi32.dll",
            "mciqtz32.dll",
            "wmvcore.dll",
            "wmasf.dll",
            "mfmediaengine.dll",
            "mferror.dll",
            "mfplay.dll",
            "mfsrcsnk.dll",
            "mfasfsrcsnk.dll",
            "mfmp4srcsnk.dll",
            "msauddecmft.dll",
            "msmpeg2vdec.dll",
            "wmvdecod.dll",
            "msdmo.dll",
            "dsdmo.dll",
            "resampledmo.dll",
            "hrtfapo.dll",
            "xactengine3_7.dll",
            "midimap.dll",
            "sapi.dll",
            "dmusic.dll",
            "dmsynth.dll",
            "dmime.dll",
            "dmloader.dll",
            "dmband.dll",
            "dmcompos.dll",
            "dmscript.dll",
            "dmstyle.dll",
            "dswave.dll",
            "dplayx.dll",
            "dpnaddr.dll",
            "dpnet.dll",
            "dpnlobby.dll",
            "dpnhpast.dll",
            "dpnhupnp.dll",
            "dpvoice.dll",
            "dpwsockx.dll",
            "mcicda.dll",
            "mciseq.dll",
            "mciwave.dll",
            "iccvid.dll",
            "ir50_32.dll",
            "iyuv_32.dll",
            "msrle32.dll",
            "msvidc32.dll",
            "mp3dmod.dll",
            "wmadmod.dll",
            "colorcnv.dll",
            "vidreszr.dll",
            "profapi.dll",
            "samlib.dll",
            "activeds.dll",
            "adsldp.dll",
            "adsldpc.dll",
            "dsrole.dll",
            "dsquery.dll",
            "dsuiext.dll",
            "ntdsapi.dll",
            "mprapi.dll",
            "srvsvc.dll",
            "coremessaging.dll",
            "bcp47langs.dll",
            "gamingtcui.dll",
            "gameux.dll",
            "cryptowinrt.dll",
            "appxdeploymentclient.dll",
            "capabilityaccessmanagerclient.dll",
            "dataexchange.dll",
            "geolocation.dll",
            "hvsimanagementapi.dll",
            "wpnapps.dll",
            "wpc.dll",
            "cryptbase.dll",
            "cryptsp.dll",
            "rsaenh.dll",
            "dssenh.dll",
            "schannel.dll",
            "kerberos.dll",
            "msv1_0.dll",
            "authz.dll",
            "msasn1.dll",
            "mssip32.dll",
            "mssign32.dll",
            "cryptxml.dll",
            "wldp.dll",
            "amsi.dll",
            "cryptdlg.dll",
            "cryptext.dll",
            "msisip.dll",
            "initpki.dll",
            "icu.dll",
            "winsqlite3.dll",
            "msi.dll",
            "odbc32.dll",
            "odbccp32.dll",
            "odbcbcp.dll",
            "esent.dll",
            "msado15.dll",
            "msdaps.dll",
            "msdasql.dll",
            "wbemprox.dll",
            "wbemdisp.dll",
            "wmiutils.dll",
            "wminet_utils.dll",
            "msxml6.dll",
            "msxml3.dll",
            "msxml.dll",
            "msxml2.dll",
            "msxml4.dll",
            "mlang.dll",
            "msdelta.dll",
            "mspatcha.dll",
            "mswsock.dll",
            "httpapi.dll",
            "websocket.dll",
            "webservices.dll",
            "dhcpcsvc6.dll",
            "fwpuclnt.dll",
            "netprofm.dll",
            "netcfgx.dll",
            "rasapi32.dll",
            "rasdlg.dll",
            "hnetcfg.dll",
            "jsproxy.dll",
            "winusb.dll",
            "ndfapi.dll",
            "qwave.dll",
            "traffic.dll",
            "vccorlib140.dll",
            "atl110.dll",
            "atl.dll",
            "atlthunk.dll",
            "msvcm80.dll",
            "msvcm90.dll",
            "msvcirt.dll",
            "msvcp_win.dll",
            "crtdll.dll",
            "msvcr120.dll",
        ] {
            assert_eq!(canonical_dll(own), own);
        }
    }

    #[test]
    fn dll_route_parse_and_roundtrip() {
        let cases = [
            ("builtin", DllRoute::Builtin { provider: None }, "builtin"),
            (
                "builtin:Bink2W64.dll",
                DllRoute::Builtin {
                    provider: Some("bink2w64.dll".into()),
                },
                "builtin:bink2w64.dll",
            ),
            ("guest", DllRoute::Guest, "guest"),
            ("pe", DllRoute::Guest, "guest"),
            ("jit", DllRoute::Guest, "guest"),
            ("fallback", DllRoute::Guest, "guest"),
            ("guest-only", DllRoute::GuestOnly, "guest-only"),
            ("strict-guest", DllRoute::GuestOnly, "guest-only"),
            ("disabled", DllRoute::Disabled, "disabled"),
            ("deny", DllRoute::Disabled, "disabled"),
            ("block", DllRoute::Disabled, "disabled"),
            ("alias:XAudio2_9Redist.dll", DllRoute::Alias("xaudio2_9redist.dll".into()), "alias:xaudio2_9redist.dll"),
        ];
        for (input, expected, toml) in cases {
            let parsed = DllRoute::parse(input).unwrap();
            assert_eq!(parsed, expected);
            assert_eq!(parsed.to_toml_value(), toml);
            assert_eq!(DllRoute::parse(&parsed.to_toml_value()).unwrap(), expected);
        }
        assert!(DllRoute::parse("").is_none());
        assert!(DllRoute::parse("builtin:").is_none());
        assert!(DllRoute::parse("alias:").is_none());
        assert!(DllRoute::parse("unknown").is_none());
    }

    #[test]
    fn routing_table_precedence_and_features() {
        let toml = r#"
[runtime]
builtin_overrides = "-bink2w64.dll,custom_legacy.dll"

[middleware.physx]
version = "3.4"
mode = "guest-only"

[middleware.xess]
mode = "disabled"

[dlls]
"libxess.dll" = "builtin"
"physx3_x64.dll" = "guest"
"my_hop1.dll" = "alias:my_hop2.dll"
"my_hop2.dll" = "alias:my_hop3.dll"
"my_hop3.dll" = "builtin:d3dcompiler_46.dll"
"#;
        let manifest = GameManifest::parse(toml);
        let plugin_defaults = &[
            ("plugin_only.dll", "builtin"),
            ("custom_legacy.dll", "disabled"),
        ];

        // Precedence without env override:
        // defaults < plugin < builtin_overrides < [middleware.*] < [dlls]
        let t = DllRoutingTable::from_manifest(&manifest, plugin_defaults, None);
        assert!(t.is_builtin_override("plugin_only.dll"));
        // builtin_overrides beats plugin_defaults
        assert!(t.is_builtin_override("custom_legacy.dll"));
        assert!(!t.is_disabled("custom_legacy.dll"));
        // builtin_overrides disables default builtin bink2w64.dll
        assert!(!t.is_builtin_override("bink2w64.dll"));
        assert_eq!(t.route("bink2w64.dll"), DllRoute::Guest);
        // [middleware.physx] sets 3.4 DLLs to GuestOnly, but [dlls] overrides physx3_x64.dll to Guest
        assert!(t.is_guest_only("physx3common_x64.dll"));
        assert!(!t.is_guest_only("physx3_x64.dll"));
        assert_eq!(t.route("physx3_x64.dll"), DllRoute::Guest);
        // [middleware.xess] disables all XeSS DLLs, but [dlls] re-enables libxess.dll as Builtin
        assert!(t.is_builtin_override("libxess.dll"));
        assert!(t.is_disabled("libxess_dx12.dll"));
        assert!(t.is_disabled("libxess_dx11.dll"));
        // Alias chain + Builtin provider canonicalization
        assert_eq!(t.resolve_target_dll("my_hop1.dll"), "d3dcompiler_47.dll");

        // Env override beats everything
        let t_env = DllRoutingTable::from_manifest(
            &manifest,
            plugin_defaults,
            Some("bink2w64.dll,libxess.dll=disabled,!custom_legacy.dll,my_alias.dll=alias:nvapi.dll"),
        );
        assert!(t_env.is_builtin_override("bink2w64.dll"));
        assert!(t_env.is_disabled("libxess.dll"));
        assert!(!t_env.is_builtin_override("custom_legacy.dll"));
        assert_eq!(t_env.resolve_target_dll("my_alias.dll"), "nvapi64.dll");

        // Env "0" disables all builtin overrides
        let t_zero = DllRoutingTable::from_manifest(&manifest, plugin_defaults, Some("0"));
        assert!(t_zero.disable_all_builtin_overrides());
        assert!(!t_zero.is_builtin_override("steam_api64.dll"));
        assert!(!t_zero.is_builtin_override("libxess.dll"));

        // Env "all" forces builtins
        let t_all = DllRoutingTable::from_manifest(&manifest, plugin_defaults, Some("all"));
        assert!(t_all.force_all_builtins());
        assert!(t_all.is_builtin_override("physx3_x64.dll"));
        assert!(t_all.is_builtin_override("anything_random.dll"));
    }

    #[test]
    fn should_strip_pc_dll_parity_and_routing_integration() {
        let empty = BTreeSet::new();
        let default_table = DllRoutingTable::new();
        assert!(default_table.is_builtin_override("d3d12.dll"));
        assert!(default_table.is_builtin_override("d3d12core.dll"));
        assert!(default_table.should_strip_pc_dll("D3D12Core.dll", &empty));
        assert!(default_table.should_strip_pc_dll("nvngx_dlss.dll", &empty));
        assert!(default_table.should_strip_pc_dll("NRD.dll", &empty));
        assert!(!default_table.should_strip_pc_dll("PhysX3_x64.dll", &empty));
        assert!(!default_table.should_strip_pc_dll("readme.txt", &empty));

        // Explicit Guest route protects NRD.dll even with empty keep_dlls
        let m = GameManifest::parse(
            r#"
[dlls]
"nrd.dll" = "guest"
"custom_unused.dll" = "disabled"
"#,
        );
        let t = m.routing_table(&[], None);
        assert!(!t.should_strip_pc_dll("NRD.dll", &empty));
        assert!(t.should_strip_pc_dll("custom_unused.dll", &empty));

        // keep_dlls overrides even Disabled / EXACT_STRIP
        let keep: BTreeSet<String> = ["d3d12core.dll".into(), "custom_unused.dll".into()]
            .into_iter()
            .collect();
        assert!(!t.should_strip_pc_dll("D3D12Core.dll", &keep));
        assert!(!t.should_strip_pc_dll("custom_unused.dll", &keep));
    }
}
