//! Opt-in PlayStation PC SDK discovery. The Windows path is a process-local
//! mount. Normal guest routing, explicit installs, and other titles stay intact.

use anyhow::{ensure, Context, Result};
use port_factory::pspc::{self, INSTALLER, SERIES_DIR, VERSION};
use port_manifest::{DllRoute, DllRoutingTable, GameManifest};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use win32_rt as w;

// The runner has one loader per process. Absence means ordinary guest
// routing. A failed opt-in must not start an unrelated Windows RPC service.
static OFFLINE_SDK: OnceLock<OfflineSdk> = OnceLock::new();

#[derive(Debug)]
enum OfflineSdk {
    Unavailable,
    Ready(PathBuf),
}

pub(super) fn image_hooks(name: &str, host: &Path, bytes: &[u8]) -> Result<&'static [w::Export]> {
    let Some(provider) = OFFLINE_SDK.get() else {
        return Ok(&[]);
    };
    provider.hooks(name, host, bytes)
}

impl OfflineSdk {
    fn hooks(&self, name: &str, host: &Path, bytes: &[u8]) -> Result<&'static [w::Export]> {
        match (self, name) {
            (Self::Unavailable, "pspcsdk.dll") => {
                anyhow::bail!("offline PlayStation PC SDK unavailable")
            }
            (Self::Ready(dir), "pspcsdk.dll") => {
                ensure!(
                    host == dir.join("PsPcSdk.dll") && pspc::matches_image(name, bytes),
                    "refusing an unverified PlayStation PC SDK image in offline mode"
                );
                Ok(w::middleware::pspc::HOOKS)
            }
            (Self::Ready(dir), "libscepad.dll") if host == dir.join("libScePad.dll") => {
                ensure!(
                    pspc::matches_image(name, bytes),
                    "unexpected controller driver contents"
                );
                Ok(&[])
            }
            _ => Ok(&[]),
        }
    }
}

fn selected(manifest: &GameManifest, routing: &DllRoutingTable) -> bool {
    manifest.middleware.contains_key("pspc")
        && matches!(
            routing.route("pspcsdk.dll"),
            DllRoute::Builtin { provider: None }
        )
        && !manifest.native_modules.contains_key("pspcsdk.dll")
}

pub(super) fn configure(
    manifest: &GameManifest,
    routing: &DllRoutingTable,
    game_dir: &Path,
    translator_root: &Path,
) {
    if !selected(manifest, routing) {
        return;
    }
    let provider = match install(manifest, game_dir, translator_root) {
        Ok(dir) => {
            // The host functions use the same dispatcher as other Win64
            // entry points. No guest instruction or export table is patched.
            for hook in w::middleware::pspc::HOOKS {
                w::register_native_va(hook.ptr.0 as u64, hook.ptr.0 as usize);
            }
            log::info!(
                "PlayStation PC SDK {VERSION} using the original DLLs with signed-out hooks"
            );
            OfflineSdk::Ready(dir)
        }
        Err(error) => {
            log::warn!("PlayStation PC offline provider unavailable: {error:#}");
            OfflineSdk::Unavailable
        }
    };
    OFFLINE_SDK
        .set(provider)
        .expect("runner configures the SDK once");
}

fn install(manifest: &GameManifest, game_dir: &Path, translator_root: &Path) -> Result<PathBuf> {
    let version = manifest.middleware_version("pspc").unwrap_or(VERSION);
    ensure!(
        version == VERSION,
        "unsupported PlayStation PC SDK version {version}"
    );
    let existing = w::path::to_host(SERIES_DIR).context("cannot resolve SDK directory")?;
    let installed = w::path::to_host(&format!(r"{SERIES_DIR}\{version}"))
        .context("cannot resolve SDK version")?;
    if pspc::matches_runtime(&installed) {
        return Ok(installed.canonicalize()?);
    }
    // Leave existing installations and explicit mounts alone. An empty
    // directory under the default ProgramData is common after uninstalling.
    let custom_mount = w::path::list_mounts()
        .iter()
        .any(|(prefix, _)| intersects_sdk(prefix));
    ensure!(
        existing.starts_with(translator_root.join("ProgramData"))
            && !custom_mount
            && (!existing.try_exists()? || existing.read_dir()?.next().is_none()),
        "existing SDK directory {} lacks the verified {version} runtime",
        existing.display()
    );
    let cache = translator_root.join("AppData/Local/PortFactory/PlayStation");
    let series = pspc::prepare(&game_dir.join(INSTALLER), &cache)?;
    w::path::add_mount(SERIES_DIR, &series);
    Ok(series.join(version).canonicalize()?)
}

fn intersects_sdk(prefix: &str) -> bool {
    // Mounts are normalized by add_mount. Only more specific mappings than
    // the standard C:\ProgramData mount can be hidden by mounting S22.
    let prefix = format!(r"{}\", prefix.to_ascii_lowercase());
    let series = format!(r"{}\", SERIES_DIR.to_ascii_lowercase());
    prefix.len() > r"c:\programdata\".len()
        && (prefix.starts_with(&series) || series.starts_with(&prefix))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_mounts_are_matched_on_component_boundaries() {
        assert!(!intersects_sdk(r"C:\ProgramData"));
        assert!(!intersects_sdk(r"C:\ProgramData\ShaderCache"));
        assert!(!intersects_sdk(&format!("{SERIES_DIR}0")));
        assert!(intersects_sdk(&SERIES_DIR.to_lowercase()));
        assert!(intersects_sdk(SERIES_DIR.rsplit_once('\\').unwrap().0));
        assert!(intersects_sdk(&format!(r"{SERIES_DIR}\{VERSION}")));
    }

    #[test]
    fn reject_foreign_or_changed_images_without_intercepting_other_libraries() {
        let dir = PathBuf::from("sdk");
        let sdk = OfflineSdk::Ready(dir.clone());
        let image = dir.join("PsPcSdk.dll");
        assert!(OfflineSdk::Unavailable
            .hooks("pspcsdk.dll", &image, b"")
            .is_err());
        assert!(sdk
            .hooks("pspcsdk.dll", Path::new("other/PsPcSdk.dll"), b"")
            .is_err());
        assert!(sdk.hooks("pspcsdk.dll", &image, b"changed").is_err());
        assert!(sdk
            .hooks("libscepad.dll", &dir.join("libScePad.dll"), b"changed")
            .is_err());
        assert!(sdk
            .hooks("other.dll", Path::new("other.dll"), b"")
            .unwrap()
            .is_empty());
    }

    #[test]
    fn only_the_opted_in_effective_builtin_route_uses_the_provider() {
        let unrelated = GameManifest::default();
        assert!(!selected(
            &unrelated,
            &unrelated.routing_table(&[], Some("all"))
        ));
        let m = GameManifest::parse(
            "[middleware.pspc]\nversion = \"3.50.00.11\"\nmode = \"builtin\"\n",
        );
        let routes = m.routing_table(&[], None);
        assert!(selected(&m, &routes));
        assert_eq!(routes.route("libScePad.dll"), DllRoute::Guest);
        for spec in [
            "0",
            "pspcsdk.dll=guest",
            "pspcsdk.dll=guest-only",
            "pspcsdk.dll=disabled",
            "pspcsdk.dll=builtin:other.dll",
        ] {
            assert!(!selected(&m, &m.routing_table(&[], Some(spec))), "{spec}");
        }
        let parsed = GameManifest::parse(&m.to_toml());
        assert_eq!(parsed.middleware_version("pspc"), Some(VERSION));
        assert!(selected(&parsed, &parsed.routing_table(&[], None)));
    }
}
