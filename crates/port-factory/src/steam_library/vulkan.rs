//! Explicit macOS direct Vulkan delivery. Keep private capture inputs outside
//! the copied game, stage only the closed store and supplied driver/notices,
//! and bind the final nested signatures before compiling the launcher.

use super::macos_bundle::parse_vtool_macos_versions;
use crate::bundle_common::{
    otool_install_names, otool_linked_libs, set_executable_mode, TempDirGuard,
};
use anyhow::{ensure, Context, Result};
use dxil_metal::{
    compiler::DEFAULT_MIN_MACOS,
    native::native_target,
    precompiled::{ensure_outside_bundle, os_version},
    spirv_metal::ApplePlatform,
    vulkan_bundle::{Package, DRIVER, NOTICES, ROOT, STORE},
    vulkan_store::{self, Capture, Store},
};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(Debug, Clone)]
pub struct VulkanOptions {
    /// Import a closed build. With a capture, also require an exact match.
    pub store: Option<PathBuf>,
    /// Rebuild privately from this capture if no store was supplied.
    pub capture: Option<PathBuf>,
    /// One user-supplied, relocatable driver, never searched for or downloaded.
    pub moltenvk: PathBuf,
    /// Combined license, changes and third-party notices for this exact build.
    pub notices: PathBuf,
}

impl VulkanOptions {
    pub(super) fn check_paths(&self, game: &Path, out: &Path) -> Result<()> {
        ensure!(
            self.store.is_some() || self.capture.is_some(),
            "supply --vulkan-store or --vulkan-capture"
        );
        let game = game.canonicalize()?;
        for input in self
            .store
            .iter()
            .chain(&self.capture)
            .chain([&self.moltenvk, &self.notices])
        {
            let resolved = input
                .canonicalize()
                .with_context(|| format!("Vulkan input {}", input.display()))?;
            ensure!(
                !resolved.starts_with(&game),
                "keep Vulkan packaging inputs outside the copied game directory: {}",
                input.display()
            );
            ensure_outside_bundle(&resolved, out)?;
        }
        Ok(())
    }

    pub(super) fn stage(&self, app: &Path) -> Result<Staged> {
        let target = native_target()?;
        let [major, minor, _] = os_version(DEFAULT_MIN_MACOS)?;
        ensure!(
            target.platform == ApplePlatform::MacOS && target.min_os <= (major, minor),
            "expected a macOS Vulkan target compatible with the app minimum {DEFAULT_MIN_MACOS}"
        );
        let work = TempDirGuard::beside(app)?;
        let payload = work.path().join("payload");
        fs::create_dir(&payload)?;
        let notices = fs::read_to_string(&self.notices).context("reading --moltenvk-notices")?;
        ensure!(
            !notices.trim().is_empty() && !notices.contains('\0'),
            "provide nonempty UTF-8 notices for this driver and its dependencies"
        );
        fs::write(payload.join(NOTICES), notices.as_bytes())?;
        let driver = app.join("Contents").join(DRIVER);
        ensure!(
            self.moltenvk.is_file(),
            "--moltenvk requires an explicit dylib file"
        );
        fs::copy(&self.moltenvk, &driver)?;
        set_executable_mode(&driver)?;
        check_driver(&driver)?;

        let dst = payload.join(STORE);
        let capture = self
            .capture
            .as_deref()
            .map(Capture::open)
            .transpose()
            .context("opening private Vulkan capture")?;
        let store = if let Some(src) = &self.store {
            let source = Store::open(src).context("verifying the supplied Vulkan store")?;
            source.require_target(target)?;
            fs::create_dir(&dst)?;
            // Copy only the canonical inventory and referenced libraries.
            // The reader rejects extra entries, subdirectories and symlinks.
            fs::copy(src.join(vulkan_store::INDEX), dst.join(vulkan_store::INDEX))?;
            let mut libraries = std::collections::BTreeSet::new();
            for group in source.inventory().groups.values() {
                for artifact in &group.stages {
                    if libraries.insert(&artifact.metallib_sha256) {
                        let name = format!("{}.metallib", artifact.metallib_sha256);
                        fs::copy(src.join(&name), dst.join(&name))?;
                    }
                }
            }
            let copy = Store::open(&dst)?;
            ensure!(
                copy.id() == source.id(),
                "Vulkan inventory changed while copying"
            );
            copy
        } else {
            vulkan_store::rebuild(
                capture.as_ref().context("missing Vulkan capture")?,
                &dst,
                target,
            )
            .context("building the portable Vulkan store")?
        };
        store.require_target(target)?;
        if let Some(capture) = capture {
            store.verify_capture(&capture)?;
        }
        Ok(Staged {
            work,
            id: store.id().to_owned(),
        })
    }
}

pub(super) struct Staged {
    work: TempDirGuard,
    id: String,
}

impl Staged {
    /// Do this after the offline AOT pass and nested code signing. Never expose
    /// a partially assembled package to a runner or move a capture into it.
    pub(super) fn install(self, contents: &Path, primary: &Path) -> Result<Package> {
        fs::rename(self.work.path().join("payload"), contents.join(ROOT))?;
        let package = Package::for_signing(contents, primary)?;
        ensure!(
            package.store.id() == self.id,
            "Vulkan build changed before signing"
        );
        let file = contents.join("Info.plist");
        let plist = fs::read_to_string(&file)?;
        let (head, tail) = plist
            .rsplit_once("</dict>")
            .context("missing generated plist dictionary")?;
        fs::write(
            file,
            format!("{head}    {}\n</dict>{tail}", package.plist_entry()),
        )?;
        Ok(package)
    }
}

/// Do not lower the Mach-O deployment field or silently copy non-system
/// dependencies. The explicit driver must already be self-contained.
pub(super) fn check_driver(driver: &Path) -> Result<()> {
    let ids = otool_install_names(driver, Some("arm64"));
    ensure!(
        ids.len() == 1 && ids.contains("@rpath/libMoltenVK.dylib"),
        "expected a relocatable arm64 driver with install name @rpath/libMoltenVK.dylib"
    );
    let deps = otool_linked_libs(driver, Some("arm64"))?
        .context("cannot inspect MoltenVK dependencies")?;
    for dep in deps {
        ensure!(
            (ids.contains(&dep)
                || dep.starts_with("/usr/lib/")
                || dep.starts_with("/System/Library/"))
                && !dep.split('/').any(|part| part == ".."),
            "MoltenVK requires an external dependency: {dep}"
        );
    }
    let out = Command::new("vtool")
        .args(["-arch", "arm64", "-show-build"])
        .arg(driver)
        .output()?;
    let versions = parse_vtool_macos_versions(&String::from_utf8_lossy(&out.stdout));
    ensure!(
        out.status.success()
            && versions.len() == 1
            && os_version(&versions[0].0)? <= os_version(DEFAULT_MIN_MACOS)?,
        "cannot confirm MoltenVK arm64 deployment for macOS {DEFAULT_MIN_MACOS}"
    );
    Ok(())
}

/// Verify the final generated launcher, the loaded driver and the stage
/// exports without launching an arbitrary game or claiming pipeline links.
pub(super) fn verify_launch(launcher: &Path, package: &Package) -> Result<String> {
    check_driver(&package.driver)?;
    let home = TempDirGuard::create_unique("port-vulkan-verify")?;
    let mut cmd = Command::new(launcher.canonicalize()?);
    cmd.arg("--verify-vulkan-package")
        .current_dir(home.path())
        .env_clear()
        .env("HOME", home.path())
        .env("CFFIXED_USER_HOME", home.path())
        .env("TMPDIR", home.path())
        .env("PATH", "/usr/bin:/bin")
        .env("PORT_LOG_DIR", home.path().join("logs"))
        .env("PORT_HEADLESS", "1");
    for key in ["MTL_DEBUG_LAYER", "MTL_SHADER_VALIDATION"] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    let out = cmd
        .output()
        .context("starting the signed Vulkan launcher")?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let prefix = format!("PORT_VK_PACKAGE verified {} device=", package.description());
    let report = stdout
        .lines()
        .find(|l| l.strip_prefix(&prefix).is_some_and(|s| !s.is_empty()));
    let report = report.filter(|_| out.status.success()).with_context(|| {
        format!(
            "Vulkan launcher preflight failed ({}): {stdout}\n{stderr}",
            out.status
        )
    })?;
    if !stderr.is_empty() {
        eprint!("{stderr}");
    }
    Ok(format!(
        "{report}. Device libraries opened. Guest pipeline links and readbacks require a run"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inputs_stay_outside_the_copied_payload_and_output() {
        let tmp = TempDirGuard::create_unique("vulkan-private").unwrap();
        let root = tmp.path();
        let game = root.join("Game");
        let app = root.join("New.app");
        fs::create_dir(&game).unwrap();
        let mut options = VulkanOptions {
            store: None,
            capture: None,
            moltenvk: root.join("driver"),
            notices: root.join("licenses"),
        };
        fs::write(&options.moltenvk, []).unwrap();
        fs::write(&options.notices, []).unwrap();
        assert!(options.check_paths(&game, &app).is_err());
        options.capture = Some(game.clone());
        let err = options.check_paths(&game, &app).unwrap_err();
        assert!(err.to_string().contains("outside the copied game"));
        let capture = root.join("private");
        fs::create_dir(&capture).unwrap();
        options.capture = Some(capture.clone());
        assert!(options
            .check_paths(&game, &capture.join("build.app"))
            .is_err());
        options.check_paths(&game, &app).unwrap();
        assert!(!app.exists());
    }

    #[test]
    fn a_missing_store_cannot_downgrade_an_app_or_be_an_export_destination() {
        let tmp = TempDirGuard::create_unique("vulkan-identity").unwrap();
        let contents = tmp.path().join("Game.app/Contents");
        fs::create_dir_all(contents.join(ROOT)).unwrap();
        assert!(dxil_metal::vulkan_bundle::required(&contents).unwrap());
        fs::remove_dir(contents.join(ROOT)).unwrap();
        assert!(!dxil_metal::vulkan_bundle::required(&contents).unwrap());
        fs::write(
            contents.join("Info.plist"),
            "<key>PortVulkanPackage</key><string>lost</string>",
        )
        .unwrap();
        assert!(dxil_metal::vulkan_bundle::required(&contents).unwrap());
        assert!(
            dxil_metal::precompiled::ensure_unsealed_destination(&contents.join("new")).is_err()
        );
        assert!(Package::verify(&contents, Path::new("guest.exe")).is_err());
    }

    #[test]
    fn private_records_and_second_drivers_are_not_distribution_inputs() {
        let tmp = TempDirGuard::create_unique("vulkan-extras").unwrap();
        let app = tmp.path();
        let contents = app.join("Contents");
        let cache = contents.join("Resources/ShaderCache");
        let game = contents.join("Resources/Game");
        fs::create_dir_all(&game).unwrap();
        fs::create_dir_all(contents.join(ROOT)).unwrap();
        fs::create_dir(contents.join("Frameworks")).unwrap();
        fs::write(contents.join(DRIVER), []).unwrap();
        // A game's own SPIR-V assets are valid runtime inputs.
        fs::write(game.join("original.spv"), []).unwrap();
        let check = || crate::bundle_common::check_sealed_extras(app, &cache);
        check().unwrap();
        for name in [
            "a.request-v1.json",
            "b.linked-v1.json",
            "libMoltenVK.dylib",
            "vulkan-store",
        ] {
            let file = game.join(name);
            fs::write(&file, []).unwrap();
            assert!(check().is_err(), "{name}");
            fs::remove_file(file).unwrap();
        }
    }
}
