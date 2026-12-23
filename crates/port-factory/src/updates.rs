//! Updates are explicit. A trusted caller supplies the expected digest independently.
use crate::{
    bundle_codesign::{hex_encode, sha256_file},
    bundle_common::TempDirGuard,
    runtime_sdk::{self, Manifest},
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    cmp::Ordering,
    fs,
    path::{Component, Path},
    process::Command,
};

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct SemVer {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Vec<String>,
}

fn is_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-'
}

fn is_numeric_ident(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

impl SemVer {
    pub(crate) fn parse(raw: &str) -> Result<Self> {
        let (rest, build) = match raw.split_once('+') {
            Some((a, b)) => (a, Some(b)),
            None => (raw, None),
        };
        if let Some(b) = build {
            ensure!(
                !b.is_empty()
                    && b.split('.')
                        .all(|id| !id.is_empty() && id.bytes().all(is_ident_byte)),
                "invalid semver build metadata: {raw}"
            );
        }
        let (core, pre_raw) = match rest.split_once('-') {
            Some((a, b)) => (a, Some(b)),
            None => (rest, None),
        };
        let mut nums = core.split('.');
        let mut next_u64 = || -> Result<u64> {
            let p = nums.next().with_context(|| format!("invalid semver: {raw}"))?;
            ensure!(
                is_numeric_ident(p) && !(p.len() > 1 && p.starts_with('0')),
                "invalid semver component: {raw}"
            );
            p.parse::<u64>()
                .with_context(|| format!("semver component overflow: {raw}"))
        };
        let (major, minor, patch) = (next_u64()?, next_u64()?, next_u64()?);
        ensure!(nums.next().is_none(), "invalid semver: {raw}");
        let mut pre = Vec::new();
        if let Some(p) = pre_raw {
            ensure!(!p.is_empty(), "invalid semver pre-release: {raw}");
            for id in p.split('.') {
                ensure!(
                    !id.is_empty() && id.bytes().all(is_ident_byte),
                    "invalid semver pre-release: {raw}"
                );
                if is_numeric_ident(id) {
                    ensure!(
                        !(id.len() > 1 && id.starts_with('0')),
                        "invalid semver numeric pre-release: {raw}"
                    );
                }
                pre.push(id.to_owned());
            }
        }
        Ok(Self {
            major,
            minor,
            patch,
            pre,
        })
    }

    pub(crate) fn cmp_precedence(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
                (true, true) => Ordering::Equal,
                (true, false) => Ordering::Greater,
                (false, true) => Ordering::Less,
                (false, false) => {
                    for (a, b) in self.pre.iter().zip(&other.pre) {
                        let ord = match (is_numeric_ident(a), is_numeric_ident(b)) {
                            (true, true) => a.len().cmp(&b.len()).then_with(|| a.cmp(b)),
                            (true, false) => Ordering::Less,
                            (false, true) => Ordering::Greater,
                            (false, false) => a.cmp(b),
                        };
                        if ord != Ordering::Equal {
                            return ord;
                        }
                    }
                    self.pre.len().cmp(&other.pre.len())
                }
            })
    }
}

fn newer(latest: &str, current: &str) -> Result<bool> {
    Ok(SemVer::parse(latest)?
        .cmp_precedence(&SemVer::parse(current)?)
        .is_gt())
}

fn report(
    app: &str,
    sdk: Option<(&str, &str)>,
    latest: Option<Value>,
    absent: &str,
) -> Result<Value> {
    let mut status = absent;
    if let Some(ref release) = latest {
        ensure!(release["schema_version"] == 1, "unsupported release schema");
        let app_update = newer(release["version"].as_str().context("missing version")?, app)?;
        let runtime = &release["runtime_sdk"];
        let sdk_update = if runtime.is_null() {
            false
        } else {
            let v = runtime["sdk_version"]
                .as_str()
                .context("missing sdk_version")?;
            SemVer::parse(v)?;
            match sdk {
                Some((current, _)) => newer(v, current)?,
                None => true,
            }
        };
        status = match (app_update, sdk_update) {
            (true, true) => "both_updates_available",
            (true, false) => "app_update_available",
            (false, true) => "runtime_update_available",
            _ => "up_to_date",
        };
    }
    Ok(
        json!({"status":status,"current":{"app_version":app,"sdk_version":sdk.map(|s|s.0),
        "shader_namespace":sdk.map(|s|s.1)},"latest":latest}),
    )
}

pub fn check(
    root: Option<&Path>,
    app: &str,
    url: Option<&str>,
    file: Option<&str>,
) -> Result<Value> {
    SemVer::parse(app)?;
    let manifest = root
        .filter(|path| runtime_sdk::is_sdk(path))
        .map(Manifest::read)
        .transpose()?;
    let sdk = manifest
        .as_ref()
        .map(|m| (m.sdk_version.as_str(), m.shader_namespace.as_str()));
    ensure!(
        file.is_none() || url.is_none(),
        "choose one release manifest source"
    );
    let configured = std::env::var("PORT_UPDATE_URL").ok();
    let bytes = if let Some(path) = file {
        fs::read(path)?
    } else if let Some(url) = url.or(configured.as_deref()).filter(|u| !u.is_empty()) {
        ensure!(
            url.starts_with("https://"),
            "release manifest requires HTTPS"
        );
        let response = Command::new("/usr/bin/curl")
            .args([
                "-q",
                "--silent",
                "--fail",
                "--location",
                "--proto",
                "=https",
                "--max-time",
                "20",
                "--max-filesize",
                "1048576",
                "--url",
                url,
            ])
            .output()?;
        if !response.status.success() {
            return report(app, sdk, None, "unavailable");
        }
        response.stdout
    } else {
        return report(app, sdk, None, "not_configured");
    };
    report(app, sdk, Some(serde_json::from_slice(&bytes)?), "")
}

fn extract(archive: &Path, stage: &Path) -> Result<()> {
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(fs::File::open(archive)?));
    for entry in tar.entries()? {
        let mut entry = entry?;
        let path = entry.path()?;
        let kind = entry.header().entry_type();
        ensure!(
            path.starts_with("Runtime")
                && path.components().all(|c| matches!(c, Component::Normal(_)))
                && (kind.is_file() || kind.is_dir()),
            "unsafe Runtime archive entry: {}",
            path.display()
        );
        let out = stage.join(&path);
        if kind.is_dir() {
            fs::create_dir_all(out)?;
        } else {
            fs::create_dir_all(out.parent().context("missing archive parent")?)?;
            let mut file = fs::File::create_new(out)?;
            std::io::copy(&mut entry, &mut file)?;
            if entry.header().mode()? & 0o111 != 0 {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(fs::Permissions::from_mode(0o755))?;
            }
        }
    }
    Ok(())
}

pub fn install(archive: &Path, expected: &str, dest: Option<&Path>) -> Result<Value> {
    ensure!(
        expected.len() == 64 && expected.bytes().all(|c| c.is_ascii_hexdigit()),
        "expected 64 hex SHA-256 digits"
    );
    // Hash and extract the same private snapshot even if the download changes.
    let temp = TempDirGuard::create_private("port-update")?;
    let snapshot = temp.path().join("archive");
    crate::bundle_common::clone_or_copy(archive, &snapshot)?;
    ensure!(
        hex_encode(&sha256_file(&snapshot)?).eq_ignore_ascii_case(expected),
        "archive SHA-256 mismatch"
    );
    let base = match dest {
        Some(dir) => std::path::absolute(dir)?
            .parent()
            .context("missing destination parent")?
            .to_owned(),
        None => runtime_sdk::env_path("HOME")
            .context("HOME is unset")?
            .join("Library/Application Support/PortFactory/Runtime"),
    };
    fs::create_dir_all(&base)?;
    let stage = TempDirGuard::create_private_in(&base, ".port-update-stage")?;
    extract(&snapshot, stage.path())?;
    let runtime = stage.path().join("Runtime");
    let m = runtime_sdk::verify(&runtime)?;
    let out = match dest {
        Some(dir) => std::path::absolute(dir)?,
        None => base.join(&m.sdk_version),
    };
    let current = base.join("current");
    ensure!(
        out != current && (current.is_symlink() || !current.exists()),
        "expected current to be a symlink"
    );
    ensure!(
        !out.is_symlink() && !out.exists(),
        "destination already exists: {}",
        out.display()
    );
    let link = stage.path().join("current");
    std::os::unix::fs::symlink(out.file_name().context("invalid SDK path")?, &link)?;
    fs::rename(runtime, &out)?;
    fs::rename(link, &current)?;
    Ok(json!({"path":out,"current":current,"sdk_version":m.sdk_version,"verified":true}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn versions() {
        let latest =
            json!({"schema_version":1,"version":"1.10.0","runtime_sdk":{"sdk_version":"2.0.0"}});
        for (app, sdk, status) in [
            ("1.10.0+1", "2.0.0", "up_to_date"),
            ("1.9.9", "2.0.0", "app_update_available"),
            ("1.10.0", "2.0.0-beta.1", "runtime_update_available"),
            ("1.10.0-rc.1", "1.0.0", "both_updates_available"),
        ] {
            assert_eq!(
                report(app, Some((sdk, "ns")), Some(latest.clone()), "").unwrap()["status"],
                status
            );
        }
        assert_eq!(
            report("1.0.0", None, None, "not_configured").unwrap()["status"],
            "not_configured"
        );
        let chain = [
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-alpha.beta",
            "1.0.0-beta",
            "1.0.0-beta.2",
            "1.0.0-beta.11",
            "1.0.0-rc.1",
            "1.0.0",
        ];
        for pair in chain.windows(2) {
            assert!(newer(pair[1], pair[0]).unwrap(), "{} > {}", pair[1], pair[0]);
            assert!(!newer(pair[0], pair[1]).unwrap(), "{} < {}", pair[0], pair[1]);
        }
        assert!(!newer("1.0.0+build.2", "1.0.0+build.1").unwrap());
        for bad in ["", "1.0", "01.0.0", "1.02.0", "1.0.0-", "1.0.0+", "1.0.0-01", "1.0.0-a..b"] {
            assert!(SemVer::parse(bad).is_err(), "expected invalid semver: {bad}");
        }
    }

    #[test]
    fn reject_parent_before_writing() -> Result<()> {
        let tmp = TempDirGuard::create_private("port-update-test")?;
        let archive = tmp.path().join("test.tar.gz");
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(
            fs::File::create(&archive)?,
            Default::default(),
        ));
        let mut h = tar::Header::new_ustar();
        let name = b"Runtime/../../evil";
        h.as_mut_bytes()[..name.len()].copy_from_slice(name);
        h.set_size(1);
        h.set_mode(0o644);
        h.set_cksum();
        tar.append(&h, &b"x"[..])?;
        tar.into_inner()?.finish()?;
        let out = tmp.path().join("sdk");
        let hash = hex_encode(&sha256_file(&archive)?);
        assert!(install(&archive, &hash, Some(&out))
            .unwrap_err()
            .to_string()
            .contains("unsafe Runtime"));
        assert!(!out.exists() && !tmp.path().join("evil").exists());
        Ok(())
    }
}
