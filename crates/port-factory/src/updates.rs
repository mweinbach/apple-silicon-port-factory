//! Updates are explicit. A trusted caller supplies the expected digest independently.
use crate::{
    bundle_codesign::{hex_encode, sha256_file},
    runtime_sdk::{self, Manifest},
};
use anyhow::{ensure, Context, Result};
use semver::Version;
use serde_json::{json, Value};
use std::{
    fs,
    path::{Component, Path},
    process::Command,
};

fn newer(latest: &str, current: &str) -> Result<bool> {
    Ok(Version::parse(latest)?
        .cmp_precedence(&Version::parse(current)?)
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
            Version::parse(v)?;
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
    Version::parse(app)?;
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
    let temp = tempfile::tempdir()?;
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
    let stage = tempfile::tempdir_in(&base)?;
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
    }

    #[test]
    fn reject_parent_before_writing() -> Result<()> {
        let tmp = tempfile::tempdir()?;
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
