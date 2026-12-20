use super::*;
use std::os::unix::fs::{symlink, PermissionsExt};

pub fn legendary() -> Option<PathBuf> {
    let base = home();
    std::env::var_os("PORT_LEGENDARY")
        .map(PathBuf::from)
        .into_iter()
        .chain([
            base.join(".local/opt/legendary/legendary"),
            base.join(".local/bin/legendary"),
        ])
        .chain(
            std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
                .map(|d| d.join("legendary")),
        )
        .find(|p| p.is_file())
}
pub fn install(r: &Request) -> Result<Value> {
    let (repo, version, asset, hash, dir, name) = match r.id.as_str() {
        "depot-downloader" => (
            "SteamRE/DepotDownloader",
            "DepotDownloader_3.4.0",
            "DepotDownloader-macos-arm64.zip",
            "60e80c7c496f3f9a079cd3c62036b35d088c27bc0149baf38f009eb57a52f6a5",
            "depotdownloader",
            "DepotDownloader",
        ),
        "legendary" => (
            "legendary-gl/legendary",
            "0.21.1",
            "legendary_macOS_arm64",
            "d87978321dba9cb731fab40c72f0a30bed55baca8b5341ab21024c5733cd837e",
            "legendary",
            "legendary",
        ),
        _ => bail!("expected depot-downloader or legendary"),
    };
    let local = home().join(".local");
    let dest = r.out.clone().unwrap_or_else(|| local.join("opt").join(dir));
    let version = r.version.as_deref().unwrap_or(version);
    identifier(version)?;
    let expected = if r.archive.is_some() || r.version.is_some() {
        r.digest
            .as_deref()
            .context("--sha256 required for custom tools")?
    } else {
        ensure!(
            r.digest.is_none(),
            "select --version or --archive for custom hashes"
        );
        hash
    };
    ensure!(
        expected.len() == 64 && expected.bytes().all(|b| b.is_ascii_hexdigit()),
        "invalid SHA-256"
    );
    let temp = temp()?;
    let archive = temp.path().join("asset");
    progress(r, "download", None, None, None);
    if let Some(src) = &r.archive {
        fs::copy(src, &archive)?;
    } else {
        let url = format!("https://github.com/{repo}/releases/download/{version}/{asset}");
        let (ok, _) = run(
            Command::new("/usr/bin/curl")
                .args([
                    "-q",
                    "--proto",
                    "=https",
                    "-fsSL",
                    "--max-time",
                    "180",
                    "-o",
                ])
                .arg(&archive)
                .arg(url),
            r,
            Input::None,
            190,
            true,
        )?;
        ensure!(ok, "release download failed");
    }
    let size = archive.metadata()?.len();
    progress(r, "verify", Some(100.), Some(size), Some(size));
    let actual: String = crate::bundle_codesign::sha256_file(&archive)?
        .iter()
        .map(|n| format!("{n:02x}"))
        .collect();
    ensure!(actual.eq_ignore_ascii_case(expected), "SHA-256 mismatch");
    let binary = if asset.ends_with(".zip") {
        let (ok, _) = run(
            Command::new("/usr/bin/unzip")
                .arg("-q")
                .arg(&archive)
                .args([name, "LICENSE", "-d"])
                .arg(temp.path()),
            r,
            Input::None,
            30,
            true,
        )?;
        ensure!(ok, "invalid tool archive");
        temp.path().join(name)
    } else {
        archive
    };
    ensure!(
        binary.is_file() && !binary.is_symlink(),
        "invalid tool binary"
    );
    let bin = std::path::absolute(dest.join(name))?;
    let link = local.join("bin").join(name);
    ensure!(
        !link.exists() || link.is_symlink() || link == bin,
        "refusing to replace an existing regular file in ~/.local/bin"
    );
    let stage = TempDirGuard::beside(&bin)?;
    let new = stage.path().join(name);
    fs::copy(binary, &new)?;
    fs::set_permissions(&new, fs::Permissions::from_mode(0o755))?;
    if temp.path().join("LICENSE").is_file() {
        fs::copy(temp.path().join("LICENSE"), stage.path().join("LICENSE"))?;
        fs::rename(stage.path().join("LICENSE"), dest.join("LICENSE"))?;
    }
    fs::rename(new, &bin)?;
    if link != bin {
        let t = TempDirGuard::beside(&link)?;
        symlink(&bin, t.path().join("link"))?;
        fs::rename(t.path().join("link"), link)?;
    }
    Ok(
        json!({"path":bin,"version":if r.archive.is_some(){r.version.as_deref()}else{Some(version)},"sha256":actual}),
    )
}
