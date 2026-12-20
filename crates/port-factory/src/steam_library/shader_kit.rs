//! Inputs for a sealed build with scripts/build_shader_kit.sh. The inventory
//! checks consistency. A caller must independently trust the kit and inputs.

use super::VulkanOptions;
use crate::bundle_codesign::{hex_encode, sha256_file};
use crate::bundle_common::{build_release_binary, cargo_target_dir, TempDirGuard};
use anyhow::{ensure, Context, Result};
use port_manifest::GameManifest;
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

/// A PE argument fixes the game root to its parent. Use a directory and an
/// explicit manifest for a nested PE or to disambiguate multiple executables.
pub(super) fn manifest_target(
    target: &Path,
    manifest: &GameManifest,
) -> Result<(PathBuf, PathBuf)> {
    let game = if target.is_dir() {
        target
    } else {
        target.parent().context("missing game directory")?
    };
    let rel = manifest.exe.as_deref().context("--manifest requires exe")?;
    ensure!(
        !rel.contains('\\')
            && Path::new(rel)
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_))),
        "--manifest exe must be a game-relative path using /"
    );
    let exe = game.join(rel);
    ensure!(
        exe.is_file()
            && exe.canonicalize()?.starts_with(game)
            && (target.is_dir() || exe == target),
        "--manifest exe must match the selected PE inside the game directory: {}",
        exe.display()
    );
    Ok((game.to_owned(), exe))
}

pub(super) enum BuildTools<'a> {
    Workspace(&'a Path),
    Kit(&'a ShaderKit),
}

impl BuildTools<'_> {
    pub fn root(&self) -> &Path {
        match self {
            Self::Workspace(root) => root,
            Self::Kit(kit) => &kit.root,
        }
    }

    /// Build both sides of the static AOT ABI together. Never fall back to
    /// stale host tools if Cargo fails, or to an unverified archive in a kit.
    pub fn static_runner_inputs(&self) -> Result<(PathBuf, PathBuf)> {
        match self {
            Self::Workspace(root) => {
                if crate::runtime_sdk::is_sdk(root) {
                    return Ok((
                        build_release_binary(root, "port-runner")?,
                        crate::runtime_sdk::artifact(root, "lib/macos/libport_loader.a", None)?,
                    ));
                }
                let status = std::process::Command::new("cargo")
                    .current_dir(root)
                    .args([
                        "build", "--release", "--target", "aarch64-apple-darwin",
                        "-p", "port-loader", "--lib", "--bin", "port-runner",
                    ])
                    .status()
                    .context("building the macOS runner and static host library")?;
                ensure!(status.success(), "static host build failed ({status})");
                let dir = cargo_target_dir(root).join("aarch64-apple-darwin/release");
                Ok((dir.join("port-runner"), dir.join("libport_loader.a")))
            }
            Self::Kit(kit) => Ok((
                kit.copy_verified("port-runner", true)?,
                kit.copy_verified("libport_loader.a", false)?,
            )),
        }
    }

    pub fn release_binary(&self, name: &str) -> Result<PathBuf> {
        match self {
            Self::Workspace(root) => build_release_binary(root, name),
            Self::Kit(kit) => kit.copy_verified(name, true),
        }
    }
}

pub(super) struct ShaderKit {
    pub root: PathBuf,
    hashes: BTreeMap<String, String>,
    work: TempDirGuard,
}

fn inventory(text: &str) -> Result<BTreeMap<String, String>> {
    let mut hashes = BTreeMap::new();
    let mut names = BTreeSet::new();
    for (i, line) in text.lines().enumerate() {
        let (digest, name) = line
            .split_once("  ")
            .with_context(|| format!("invalid SHA256SUMS line {}", i + 1))?;
        ensure!(
            digest.len() == 64
                && digest.bytes().all(|b| b.is_ascii_hexdigit())
                && name.split('/').all(|part| !matches!(part, "" | "." | "..")
                    && part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))),
            "invalid SHA256SUMS line {}",
            i + 1
        );
        // The same entry can have more than one spelling on a case-insensitive
        // volume. Still require the exact release name for each file we use.
        ensure!(
            names.insert(name.to_ascii_lowercase()),
            "duplicate SHA256SUMS entry for {name}"
        );
        hashes.insert(name.to_owned(), digest.to_ascii_lowercase());
    }
    Ok(hashes)
}

fn regular_file(root: &Path, name: &str) -> Result<PathBuf> {
    let file = root.join(name);
    ensure!(
        file.is_file() && file.canonicalize()? == file,
        "expected a regular shader kit file without symlinks: {}",
        file.display()
    );
    Ok(file)
}

impl ShaderKit {
    pub fn open(dir: &Path) -> Result<Self> {
        let root = dir.canonicalize().context("resolving --shader-kit")?;
        let sums = regular_file(&root, "SHA256SUMS")?;
        let kit = Self {
            hashes: inventory(&fs::read_to_string(sums)?)?,
            root,
            work: TempDirGuard::create_unique("port-shader-kit")?,
        };
        let factory = regular_file(&kit.root, "port-factory")?;
        let running = std::env::current_exe()?.canonicalize()?;
        kit.verify("port-factory", &running)
            .context("the executing port-factory must match --shader-kit")?;
        if factory != running {
            kit.verify("port-factory", &factory)?;
        }
        Ok(kit)
    }

    pub fn input_dirs(&self) -> [&Path; 2] {
        [&self.root, self.work.path()]
    }

    fn verify(&self, name: &str, file: &Path) -> Result<()> {
        let expected = self
            .hashes
            .get(name)
            .with_context(|| format!("missing {name} in shader kit SHA256SUMS"))?;
        ensure!(
            hex_encode(&sha256_file(file)?) == *expected,
            "shader kit SHA-256 mismatch for {name} ({})",
            file.display()
        );
        Ok(())
    }

    // Check the actual private copy used throughout packaging, including by
    // the isolated export process. Signing may subsequently change app bytes.
    fn copy_verified(&self, name: &str, executable: bool) -> Result<PathBuf> {
        let src = regular_file(&self.root, name)?;
        #[cfg(unix)]
        if executable {
            use std::os::unix::fs::PermissionsExt;
            ensure!(
                src.metadata()?.permissions().mode() & 0o111 != 0,
                "shader kit {name} is not executable"
            );
        }
        let dst = self.work.path().join(name);
        fs::create_dir_all(dst.parent().context("missing kit file parent")?)?;
        fs::copy(&src, &dst)?;
        self.verify(name, &dst)?;
        Ok(dst)
    }

    // Resolve aliases of the kit directory itself, but retain the selected
    // names below it. Even from inside the kit, a symlink must not silently
    // change builds or turn a kit file into an unchecked external input.
    fn member(&self, file: &Path) -> Result<Option<PathBuf>> {
        let mut file = std::path::absolute(file)?;
        // An explicit ../external path from the kit can still name an
        // independent build. Resolve navigation before testing membership.
        if let Some(base) = file.ancestors().find(|p| p.ends_with("..")) {
            file = base.canonicalize()?.join(file.strip_prefix(base)?);
        }
        let mut inside = false;
        for parent in file.ancestors() {
            let resolved = parent.canonicalize()?;
            if resolved == self.root {
                return Ok(Some(file.strip_prefix(parent)?.to_owned()));
            }
            inside |= resolved.starts_with(&self.root);
        }
        ensure!(!inside, "select MoltenVK files directly under --shader-kit");
        Ok(None)
    }

    /// An external driver and its notices remain explicit caller inputs.
    /// If using either kit file, require the matching inventoried pair.
    pub fn vulkan(&self, input: &VulkanOptions) -> Result<VulkanOptions> {
        let driver = self.member(&input.moltenvk)?;
        let notices = self.member(&input.notices)?;
        if driver.is_none() && notices.is_none() {
            return Ok(input.clone());
        }
        let (driver, notices) = ["capture", "sealed"]
            .map(|kind| {
                (
                    format!("moltenvk/{kind}/libMoltenVK.dylib"),
                    format!("moltenvk/{kind}/MoltenVK-notices.txt"),
                )
            })
            .into_iter()
            .find(|(lib, text)| {
                driver.as_deref() == Some(Path::new(lib))
                    && notices.as_deref() == Some(Path::new(text))
            })
            .context("use the driver and notices from the same shader kit MoltenVK build")?;
        let mut result = input.clone();
        result.moltenvk = self.copy_verified(&driver, false)?;
        result.notices = self.copy_verified(&notices, false)?;
        let text = fs::read_to_string(&result.notices)?;
        let mut ids = text
            .lines()
            .filter_map(|line| line.strip_prefix("Driver SHA-256 before application signing "));
        ensure!(
            ids.next() == Some(self.hashes[&driver].as_str()) && ids.next().is_none(),
            "shader kit MoltenVK notices must identify the supplied driver"
        );
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle_codesign::sha256_bytes;

    fn row(name: &str, bytes: &[u8]) -> String {
        format!("{}  {name}\n", hex_encode(&sha256_bytes(bytes)))
    }

    #[test]
    fn only_unambiguous_inventory_paths_and_sha256() {
        let entry = row("port-runner", b"runner");
        let inputs = format!(
            "{entry}{}",
            row("moltenvk/sealed/libMoltenVK.dylib", b"driver")
        );
        assert_eq!(inventory(&inputs).unwrap().len(), 2);
        for bad in [
            format!("{entry}{entry}"),
            format!("{entry}{}", row("Port-Runner", b"other")),
            entry.replacen("  ", " ", 1),
            entry[1..].to_owned(),
            format!("g{}", &entry[1..]),
            row("/port-runner", b""),
            row("./port-runner", b""),
            row("bin/../port-runner", b""),
            row("bin//port-runner", b""),
        ] {
            assert!(inventory(&bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn explicit_game_manifest_selects_only_a_matching_local_pe() {
        let tmp = TempDirGuard::create_unique("kit-game").unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        fs::create_dir(dir.join("bin")).unwrap();
        let exe = dir.join("bin/test.exe");
        let other = dir.join("bin/other.exe");
        fs::write(&exe, []).unwrap();
        fs::write(&other, []).unwrap();
        let select = |target: &Path, rel: &str| {
            manifest_target(
                target,
                &GameManifest {
                    exe: Some(rel.into()),
                    ..Default::default()
                },
            )
        };
        assert_eq!(
            select(&dir, "bin/test.exe").unwrap(),
            (dir.clone(), exe.clone())
        );
        assert_eq!(select(&exe, "test.exe").unwrap().1, exe);
        assert!(select(&exe, "other.exe").is_err());
        assert!(select(&dir, "missing").is_err());
        assert!(select(&dir, exe.to_str().unwrap()).is_err());
        assert!(select(&dir, "bin/../bin/test.exe").is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(std::env::current_exe().unwrap(), dir.join("escape"))
                .unwrap();
            assert!(select(&dir, "escape").is_err());
        }
    }

    #[test]
    fn kit_copies_only_verified_tools_and_paired_driver_notices() {
        let tmp = TempDirGuard::create_unique("kit-inputs").unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let runner = root.join("port-runner");
        fs::write(&runner, b"first").unwrap();
        crate::bundle_common::set_executable_mode(&runner).unwrap();
        let dir = root.join("moltenvk/sealed");
        fs::create_dir_all(&dir).unwrap();
        let driver = dir.join("libMoltenVK.dylib");
        let notices = dir.join("MoltenVK-notices.txt");
        let text = format!(
            "Driver SHA-256 before application signing {}\n",
            hex_encode(&sha256_bytes(b"driver"))
        );
        fs::write(&driver, b"driver").unwrap();
        fs::write(&notices, &text).unwrap();
        let mut kit = ShaderKit {
            root: root.clone(),
            hashes: inventory(
                &[
                    row("port-runner", b"first"),
                    row("moltenvk/sealed/libMoltenVK.dylib", b"driver"),
                    row("moltenvk/sealed/MoltenVK-notices.txt", text.as_bytes()),
                ]
                .concat(),
            )
            .unwrap(),
            work: TempDirGuard::create_unique("kit-tools").unwrap(),
        };
        let copy = BuildTools::Kit(&kit).release_binary("port-runner").unwrap();
        fs::write(&runner, b"changed").unwrap();
        assert_eq!(fs::read(copy).unwrap(), b"first");
        assert!(kit
            .copy_verified("port-runner", true)
            .unwrap_err()
            .to_string()
            .contains("mismatch"));
        assert!(kit.copy_verified("dxil-metald", true).is_err());
        let mut input = VulkanOptions {
            store: None,
            capture: None,
            moltenvk: driver,
            notices: notices.clone(),
        };
        let prepared = kit.vulkan(&input).unwrap();
        assert_eq!(fs::read_to_string(prepared.notices).unwrap(), text);
        #[cfg(unix)]
        {
            // The two names still select capture, even if both resolve to
            // a valid, inventoried sealed pair.
            let alias = root.join("moltenvk/capture");
            std::os::unix::fs::symlink(&dir, &alias).unwrap();
            let redirected = VulkanOptions {
                moltenvk: alias.join("libMoltenVK.dylib"),
                notices: alias.join("MoltenVK-notices.txt"),
                ..input.clone()
            };
            assert!(kit.vulkan(&redirected).is_err());
        }
        fs::write(&notices, "unrelated").unwrap();
        assert!(kit
            .vulkan(&input)
            .unwrap_err()
            .to_string()
            .contains("mismatch"));
        kit.hashes.insert(
            "moltenvk/sealed/MoltenVK-notices.txt".into(),
            hex_encode(&sha256_bytes(b"unrelated")),
        );
        assert!(kit
            .vulkan(&input)
            .unwrap_err()
            .to_string()
            .contains("identify"));
        input.notices = root.join("other.txt");
        fs::write(&input.notices, text).unwrap();
        assert!(kit
            .vulkan(&input)
            .unwrap_err()
            .to_string()
            .contains("same shader kit"));
    }
}
