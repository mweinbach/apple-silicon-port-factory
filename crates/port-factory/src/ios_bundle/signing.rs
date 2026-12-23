use super::{device::checked, IosBundleOptions, IosTarget};
use crate::bundle_codesign::{hex_encode, sha1_bytes};
use crate::bundle_common::{codesign_with_identity, TempDirGuard};
use anyhow::{ensure, Context, Result};
use crate::plist_xml::{Dictionary, Value};
use serde::Serialize;
use std::{fs, path::Path, process::Command, time::SystemTime};

const APP: &str = "application-identifier";
const TEAM: &str = "com.apple.developer.team-identifier";
const DEBUG: &str = "get-task-allow";

#[derive(Serialize, Debug)]
pub struct Identity {
    pub sha1: String,
    pub name: String,
    pub team_ids: Vec<String>,
    pub profile_expirations: Vec<String>,
}

fn parse_identities(text: &str) -> Vec<Identity> {
    text.lines()
        .filter_map(|line| {
            let (_, rest) = line.split_once(") ")?;
            let (sha, name) = rest.trim().split_once(" \"")?;
            if sha.len() != 40 || !sha.bytes().all(|c| c.is_ascii_hexdigit()) {
                return None;
            }
            let name = name.split_once('"')?.0;
            Some(Identity {
                sha1: sha.to_ascii_uppercase(),
                name: name.into(),
                team_ids: vec![],
                profile_expirations: vec![],
            })
        })
        .collect()
}

pub fn identities() -> Result<Vec<Identity>> {
    let mut ids = parse_identities(&String::from_utf8(checked(
        Command::new("security").args(["find-identity", "-v", "-p", "codesigning"]),
    )?)?);
    // A development certificate's display-name suffix can be a personal ID.
    // Only associate teams backed by a matching certificate in an installed profile.
    if let Some(home) = std::env::var_os("HOME") {
        for root in [
            "Library/Developer/Xcode/UserData/Provisioning Profiles",
            "Library/MobileDevice/Provisioning Profiles",
        ] {
            let Ok(files) = fs::read_dir(Path::new(&home).join(root)) else {
                continue;
            };
            for entry in files.flatten() {
                let path = entry.path();
                if path.extension().is_none_or(|s| s != "mobileprovision") {
                    continue;
                }
                let Ok(p) = decode(&path) else { continue };
                if let Some(team) = team_id(&p) {
                    for id in &mut ids {
                        if !has_cert(&p, &id.sha1) {
                            continue;
                        }
                        if !id.team_ids.iter().any(|s| s == team) {
                            id.team_ids.push(team.into());
                        }
                        if let Some(date) = p.get("ExpirationDate").and_then(Value::as_date) {
                            let value = format!("{team} · {}", crate::plist_xml::format_iso_date(date));
                            if !id.profile_expirations.contains(&value) {
                                id.profile_expirations.push(value);
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(ids)
}

pub(super) fn decode(path: &Path) -> Result<Dictionary> {
    let xml = checked(Command::new("security").args(["cms", "-D", "-i"]).arg(path))
        .context("cannot decode provisioning profile")?;
    Value::from_reader_xml(xml.as_slice())?
        .into_dictionary()
        .context("invalid provisioning profile")
}
pub(super) fn team_id(p: &Dictionary) -> Option<&str> {
    p.get("TeamIdentifier")?.as_array()?.first()?.as_string()
}
fn fingerprint(cert: &[u8]) -> String {
    hex_encode(&sha1_bytes(cert)).to_ascii_uppercase()
}
fn has_cert(p: &Dictionary, sha: &str) -> bool {
    p.get("DeveloperCertificates")
        .and_then(Value::as_array)
        .is_some_and(|certs| {
            certs
                .iter()
                .filter_map(Value::as_data)
                .any(|c| fingerprint(c) == sha)
        })
}
pub(super) fn check_device(p: &Dictionary, udid: &str) -> Result<()> {
    ensure!(
        p.get("ProvisionsAllDevices").and_then(Value::as_boolean) == Some(true)
            || p.get("ProvisionedDevices")
                .and_then(Value::as_array)
                .is_some_and(|ids| ids
                    .iter()
                    .filter_map(Value::as_string)
                    .any(|s| s.eq_ignore_ascii_case(udid))),
        "provisioning profile excludes this device. Register its UDID or use automatic signing"
    );
    Ok(())
}
fn authorized(grant: &Value, request: &Value) -> bool {
    match (grant, request) {
        (Value::String(g), Value::String(r)) => g
            .strip_suffix('*')
            .map_or(g == r, |prefix| r.starts_with(prefix)),
        (Value::Array(g), Value::Array(r)) => r.iter().all(|v| g.iter().any(|x| authorized(x, v))),
        _ => grant == request,
    }
}
fn merge(
    p: &Dictionary,
    bundle: &str,
    sha: &str,
    udid: Option<&str>,
    requested: &Dictionary,
) -> Result<Dictionary> {
    let expires: SystemTime = p
        .get("ExpirationDate")
        .and_then(Value::as_date)
        .context("missing profile expiration")?
        .into();
    ensure!(expires > SystemTime::now(), "provisioning profile expired");
    ensure!(
        has_cert(p, sha),
        "signing certificate is not in the provisioning profile"
    );
    if let Some(id) = udid {
        check_device(p, id)?;
    }
    let grants = p
        .get("Entitlements")
        .and_then(Value::as_dictionary)
        .context("missing profile entitlements")?;
    let team = team_id(p).context("missing profile team")?;
    let pattern = grants
        .get(APP)
        .and_then(Value::as_string)
        .context("missing profile application-identifier")?;
    let (prefix, _) = pattern
        .split_once('.')
        .context("invalid application-identifier")?;
    let id = Value::String(format!("{prefix}.{bundle}"));
    ensure!(
        authorized(&grants[APP], &id),
        "provisioning profile does not match bundle ID {bundle}"
    );
    let mut result = requested.clone();
    for (k, v) in requested {
        ensure!(
            grants.get(k).is_some_and(|g| authorized(g, v)),
            "profile does not authorize {k}"
        );
    }
    ensure!(
        grants.get(TEAM).and_then(Value::as_string) == Some(team),
        "profile team mismatch"
    );
    result.insert(APP.into(), id);
    result.insert(TEAM.into(), team.into());
    result.insert(
        DEBUG.into(),
        grants
            .get(DEBUG)
            .and_then(Value::as_boolean)
            .unwrap_or(false)
            .into(),
    );
    Ok(result)
}

pub(super) fn verify_profile(app: &Path, bundle: &str) -> Result<()> {
    let profile = decode(&app.join("embedded.mobileprovision"))?;
    let dir = TempDirGuard::create_unique("port-cert")?;
    let xml = checked(
        Command::new("codesign")
            .current_dir(dir.path())
            .args([
                "-d",
                "--extract-certificates",
                "--entitlements",
                "-",
                "--xml",
            ])
            .arg(app.canonicalize()?),
    )?;
    let signed = Value::from_reader_xml(xml.as_slice())?
        .into_dictionary()
        .context("missing signed entitlements")?;
    let sha = fingerprint(&fs::read(dir.path().join("codesign0"))?);
    let expected = merge(&profile, bundle, &sha, None, &signed)?;
    for key in [APP, TEAM] {
        ensure!(expected.get(key) == signed.get(key), "invalid signed {key}");
    }
    Ok(())
}

pub(super) fn memory(opts: &IosBundleOptions) -> bool {
    opts.target == IosTarget::Device && opts.memory_entitlements
}
pub(super) fn sign(
    opts: &IosBundleOptions,
    app: &Path,
    stage: &Path,
    exe: &str,
    bundle: &str,
    udid: Option<&str>,
) -> Result<()> {
    let host = opts.workspace_root.join("ios/PortHost");
    let ent = host.join("PortHost.entitlements");
    let requested = if memory(opts) {
        Value::from_file(&ent)?
            .into_dictionary()
            .context("invalid PortHost.entitlements")?
    } else {
        Dictionary::new()
    };
    if let Some(team) = &opts.team {
        let products = stage.join("products");
        let mut cmd = Command::new("xcodebuild");
        cmd.arg("-project")
            .arg(host.join("PortHost.xcodeproj"))
            .args([
                "-scheme",
                "PortHost",
                "-configuration",
                if opts.release { "Release" } else { "Debug" },
                "-destination",
            ])
            .arg(udid.map_or_else(
                || "generic/platform=iOS".to_string(),
                |id| format!("id={id}"),
            ))
            .args([
                "-allowProvisioningUpdates",
                "-allowProvisioningDeviceRegistration",
                "-derivedDataPath",
            ])
            .arg(stage.join("DerivedData"))
            .arg(format!("CONFIGURATION_BUILD_DIR={}", products.display()))
            .arg(format!("PORT_INPUT={}", app.display()))
            .arg(format!("PRODUCT_NAME={exe}"))
            .arg(format!("PRODUCT_BUNDLE_IDENTIFIER={bundle}"))
            .arg(format!("DEVELOPMENT_TEAM={team}"))
            .arg(format!(
                "IPHONEOS_DEPLOYMENT_TARGET={}",
                opts.deployment_target
            ))
            .arg("CODE_SIGN_STYLE=Automatic");
        if memory(opts) {
            cmd.arg(format!(
                "CODE_SIGN_ENTITLEMENTS={}",
                ent.canonicalize()?.display()
            ));
        }
        checked(cmd.arg("build")).context(
            "automatic signing failed. Check Xcode Accounts, team and bundle identifier",
        )?;
        let signed = products.join(format!("{exe}.app"));
        fs::rename(app, stage.join("unsigned.app"))?;
        fs::rename(signed, app)?;
        return Ok(());
    }
    let identity = opts.codesign_identity.as_deref().unwrap_or("-");
    let mut signer = identity.to_string();
    let mut entitlements = None;
    if let Some(file) = &opts.provisioning_profile {
        let embedded = app.join("embedded.mobileprovision");
        fs::copy(file, &embedded)?;
        let profile = decode(&embedded)?;
        let mut matches = identities()?.into_iter().filter(|i| {
            (i.name == identity || i.sha1.eq_ignore_ascii_case(identity))
                && has_cert(&profile, &i.sha1)
        });
        signer = matches
            .next()
            .context(
                "no matching identity in keychain and provisioning profile. Run ios-identities",
            )?
            .sha1;
        ensure!(
            matches.next().is_none(),
            "ambiguous signing identity, specify its SHA-1"
        );
        let merged = merge(&profile, bundle, &signer, udid, &requested)?;
        let file = stage.join("signed.entitlements");
        Value::Dictionary(merged).to_file_xml(&file)?;
        entitlements = Some(file);
    } else if memory(opts) {
        entitlements = Some(ent);
    }
    #[cfg(target_os = "macos")]
    if opts.moltenvk.is_some() {
        let out = codesign_with_identity(&app.join(super::vulkan::DRIVER), &signer, None)?;
        ensure!(
            out.status.success(),
            "signing MoltenVK: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let out = codesign_with_identity(app, &signer, entitlements.as_deref())?;
    ensure!(
        out.status.success(),
        "codesign failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fingerprint_matches_sha1_vectors() {
        assert_eq!(fingerprint(b""), "DA39A3EE5E6B4B0D3255BFEF95601890AFD80709");
        assert_eq!(fingerprint(b"abc"), "A9993E364706816ABA3E25717850C26C9CD0D89D");
        assert_eq!(
            fingerprint(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "84983E441C3BD26EBAAE4AA1F95129E5E54670F1"
        );
    }

    #[test]
    fn identities_and_provisioning() {
        let sha = fingerprint(b"cert");
        let ids = parse_identities(&format!(
            "  1) {sha} \"Apple Development: Test (ABC)\"\n  1 valid identities found"
        ));
        assert_eq!(ids[0].sha1, sha);
        let mut p = Dictionary::new();
        p.insert("TeamIdentifier".into(), Value::Array(vec!["TEAM".into()]));
        p.insert(
            "DeveloperCertificates".into(),
            Value::Array(vec![Value::Data(b"cert".to_vec())]),
        );
        p.insert(
            "ProvisionedDevices".into(),
            Value::Array(vec!["phone".into()]),
        );
        p.insert(
            "ExpirationDate".into(),
            Value::Date((SystemTime::now() + std::time::Duration::from_secs(90)).into()),
        );
        let mut g = Dictionary::new();
        g.insert(APP.into(), "PREFIX.org.test.*".into());
        g.insert(TEAM.into(), "TEAM".into());
        g.insert(DEBUG.into(), true.into());
        p.insert("Entitlements".into(), g.into());
        let empty = Dictionary::new();
        let check = |p: &Dictionary, id, cert: &str, dev, req: &Dictionary| {
            merge(p, id, cert, Some(dev), req)
        };
        let id = "org.test.game";
        let out = check(&p, id, &sha, "phone", &empty).unwrap();
        assert_eq!(out[APP].as_string(), Some("PREFIX.org.test.game"));
        assert_eq!(out[DEBUG].as_boolean(), Some(true));
        assert!(check(&p, "org.testing.game", &sha, "phone", &empty).is_err());
        assert!(check(&p, id, &sha, "other", &empty).is_err());
        assert!(check(&p, id, "other", "phone", &empty).is_err());
        let mut request = Dictionary::new();
        request.insert("memory".into(), true.into());
        assert!(check(&p, id, &sha, "phone", &request).is_err());
        p.insert(
            "ExpirationDate".into(),
            Value::Date(SystemTime::UNIX_EPOCH.into()),
        );
        assert!(check(&p, id, &sha, "phone", &empty).is_err());
    }
}
