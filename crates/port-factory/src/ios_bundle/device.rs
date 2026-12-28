//! CoreDevice inventory and deployment. Keep devicectl's progress off JSON stdout.
use super::{signing, verify_ios_bundle};
use crate::bundle_common::TempDirGuard;
use anyhow::{ensure, Context, Result};
use dxil_metal::precompiled::os_version;
use serde::Serialize;
use serde_json::Value;
use std::{fs, path::Path, process::Command};

#[derive(Debug, Serialize)]
pub struct Device {
    pub identifier: String,
    pub udid: String,
    pub name: String,
    pub model: String,
    pub product_type: String,
    pub platform: String,
    pub fidelity: String,
    pub state: String,
    pub tunnel: String,
    pub transport: String,
    pub pairing: String,
    pub developer_mode: String,
    pub os_version: String,
    pub free_bytes: Option<u64>,
}

fn has_connect_device_capability(v: &Value) -> bool {
    v["capabilities"].as_array().is_some_and(|caps| {
        caps.iter().any(|c| {
            c["featureIdentifier"].as_str() == Some("com.apple.coredevice.feature.connectdevice")
        })
    })
}

fn parse(root: &Value) -> Result<Vec<Device>> {
    let devices = root["result"]["devices"]
        .as_array()
        .context("missing devicectl result.devices")?;
    Ok(devices
        .iter()
        .map(|v| {
            let p = &v["properties"];
            let h = &p["hardware"];
            let c = &p["connection"];
            let s = &p["state"];
            let old = &v["deviceProperties"];
            let hw = &v["hardwareProperties"];
            let conn = &v["connectionProperties"];
            let field = |a: &Value, b: &Value| {
                a.as_str()
                    .or_else(|| b.as_str())
                    .unwrap_or("unknown")
                    .to_string()
            };
            let mode = &s["developerModeStatus"];
            let fidelity = field(&h["fidelity"], &hw["reality"]);
            let raw_state = field(&c["state"], &conn["tunnelState"]);
            let pairing = field(&c["pairingState"], &conn["pairingState"]);
            let boot_state = field(&s["bootState"], &old["bootState"]);
            // CoreDevice reports `connection.state = "disconnected"` in JSON while idle
            // for paired physical devices shown as `available (paired)` in text output,
            // because it opens the CoreDevice tunnel lazily on install/info/launch.
            // Promote only when the paired physical device is booted and advertises
            // `com.apple.coredevice.feature.connectdevice`, preserving `"disconnected"`
            // on simulators, offline/shutdown devices, and the separate raw `tunnel` field.
            let state = if raw_state == "disconnected"
                && fidelity == "physical"
                && pairing == "paired"
                && boot_state == "booted"
                && has_connect_device_capability(v)
            {
                "available".to_string()
            } else {
                raw_state
            };
            Device {
                identifier: field(&v["identifier"], &Value::Null),
                udid: field(&h["udid"], &hw["udid"]),
                name: field(&s["name"], &old["name"]),
                model: field(&h["marketingName"], &hw["marketingName"]),
                product_type: field(&h["productType"], &hw["productType"]),
                platform: field(
                    h.get("osPlatform").unwrap_or(&h["platform"]),
                    &hw["platform"],
                ),
                fidelity,
                state,
                tunnel: field(&conn["tunnelState"], &c["state"]),
                transport: field(&c["transportType"], &conn["transportType"]),
                pairing,
                developer_mode: if mode.get("enabled").is_some() {
                    "enabled".into()
                } else if mode.get("disabled").is_some() {
                    "disabled".into()
                } else {
                    field(mode, &old["developerModeStatus"])
                },
                os_version: field(
                    &p["software"]["osVersionNumber"]["stringValue"],
                    &old["osVersionNumber"],
                ),
                // internalStorageCapacity is total capacity, never free space.
                free_bytes: [s, old, h, hw].iter().find_map(|d| {
                    [
                        "availableStorageCapacity",
                        "availableStorage",
                        "freeDiskSpace",
                    ]
                    .iter()
                    .find_map(|key| d[key].as_u64())
                }),
            }
        })
        .collect())
}
pub(super) fn checked(cmd: &mut Command) -> Result<Vec<u8>> {
    let out = cmd.output().with_context(|| format!("running {cmd:?}"))?;
    ensure!(
        out.status.success(),
        "{cmd:?} failed: {} {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    Ok(out.stdout)
}
pub fn list() -> Result<Vec<Device>> {
    let tmp = TempDirGuard::create_unique("port-devices")?;
    let file = tmp.path().join("devices.json");
    checked(
        Command::new("xcrun")
            .args(["devicectl", "list", "devices", "--json-output"])
            .arg(&file)
            .args(["--timeout", "5"]),
    )?;
    parse(&serde_json::from_slice(&fs::read(file)?)?)
}
pub(super) fn tools() -> Result<()> {
    checked(Command::new("xcode-select").arg("-p"))
        .context("select the full Xcode developer directory")?;
    checked(Command::new("xcodebuild").arg("-version")).context("install and initialize Xcode")?;
    checked(Command::new("xcrun").args(["--sdk", "iphoneos", "--show-sdk-path"]))
        .context("install Xcode's iOS SDK")?;
    checked(Command::new("xcrun").args(["--find", "devicectl"]))
        .context("install Xcode with devicectl")?;
    Ok(())
}
impl Device {
    pub(crate) fn validate(&self, min: &str, bytes: u64) -> Result<()> {
        ensure!(
            self.fidelity == "physical" && self.platform == "iOS" && self.udid != "unknown",
            "select a physical iPhone or iPad with a UDID"
        );
        ensure!(
            self.pairing == "paired",
            "unlock and pair the device in Xcode"
        );
        ensure!(
            matches!(self.state.as_str(), "available" | "connected"),
            "connect and unlock the device over USB (state: {})",
            self.state
        );
        ensure!(
            self.developer_mode == "enabled",
            "enable Developer Mode in Settings > Privacy & Security"
        );
        ensure!(
            os_version(&self.os_version)? >= os_version(min)?.max([26, 0, 0]),
            "device runs {}, requires iOS {min} or newer",
            self.os_version
        );
        if let Some(free) = self.free_bytes {
            ensure!(
                free >= bytes,
                "free storage insufficient: {free} bytes available, {bytes} required"
            );
        }
        Ok(())
    }
}
pub fn lookup(id: &str) -> Result<Device> {
    list()?
        .into_iter()
        .find(|d| {
            id != "unknown"
                && (d.identifier.eq_ignore_ascii_case(id) || d.udid.eq_ignore_ascii_case(id))
        })
        .context("unknown device identifier or UDID, run ios-devices")
}

// Enumerate known identifiers only. A future product number isn't a capability.
pub fn gpu_family(product: &str) -> Option<u32> {
    match product {
        "iPhone13,1" | "iPhone13,2" | "iPhone13,3" | "iPhone13,4" => Some(1007),
        "iPhone14,2" | "iPhone14,3" | "iPhone14,4" | "iPhone14,5" | "iPhone14,6" | "iPhone14,7"
        | "iPhone14,8" | "iPhone15,2" | "iPhone15,3" | "iPhone15,4" | "iPhone15,5" => Some(1008),
        "iPhone16,1" | "iPhone16,2" | "iPhone17,1" | "iPhone17,2" | "iPhone17,3" | "iPhone17,4"
        | "iPhone17,5" => Some(1009),
        _ => None,
    }
}

pub(super) fn check_family(product: &str, required: u32) -> Result<()> {
    if let Some(actual) = gpu_family(product) {
        ensure!(
            actual >= required,
            "{product} supports Apple{}, bundle requires Apple{}. Rebuild with --gpu-family apple{}",
            actual - 1000, required - 1000, actual - 1000
        );
    } else {
        eprintln!("GPU family unknown for {product}. Compatibility will be checked on device");
    }
    Ok(())
}

pub(super) fn select(id: &str, min: &str, app: &Path) -> Result<Device> {
    let dev = lookup(id)?;
    dev.validate(min, 0)?;
    if dev.free_bytes.is_some() {
        dev.validate(min, crate::storage_opt::dir_size_bytes(app))?;
    }
    Ok(dev)
}
pub fn install(app: &Path, id: &str, launch: bool, bundle: Option<&str>) -> Result<String> {
    ensure!(
        app.is_dir() && app.extension().is_some_and(|e| e == "app"),
        "ios-install requires an .app directory"
    );
    tools()?;
    let info = crate::plist_xml::Value::from_file(app.join("Info.plist"))?;
    let min = info
        .as_dictionary()
        .and_then(|d| d.get("MinimumOSVersion"))
        .and_then(crate::plist_xml::Value::as_string)
        .context("missing MinimumOSVersion")?;
    let dev = select(id, min, app)?;
    let rep = verify_ios_bundle(app)?;
    ensure!(
        rep.ok() && rep.macho_platform_id == 2,
        "expected a verified iOS device app: {:?}",
        rep.issues
    );
    ensure!(
        bundle.is_none_or(|b| b == rep.bundle_id),
        "--bundle-id differs from Info.plist"
    );
    if let Some(family) = rep.gpu_family {
        check_family(&dev.product_type, family as u32)?;
    }
    signing::check_device(
        &signing::decode(&app.join("embedded.mobileprovision"))?,
        &dev.udid,
    )?;
    checked(
        Command::new("xcrun")
            .args([
                "devicectl",
                "device",
                "install",
                "app",
                "--device",
                &dev.identifier,
            ])
            .arg(app.canonicalize()?),
    )?;
    if launch {
        checked(Command::new("xcrun").args([
            "devicectl",
            "device",
            "process",
            "launch",
            "--device",
            &dev.identifier,
            &rep.bundle_id,
        ]))?;
    }
    Ok(rep.bundle_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn known_models_have_a_conservative_family_floor() {
        assert!(check_family("iPhone13,2", 1009).is_err());
        assert!(check_family("iPhone15,2", 1008).is_ok());
        assert_eq!(gpu_family("iPhone16,2"), Some(1009));
        assert_eq!(gpu_family("iPhone99,7"), None);
    }

    #[test]
    fn coredevice_schemas_and_preflight() {
        let mut json = serde_json::json!({"result":{"devices":[
        {"identifier":"ID","properties":{"hardware":{"fidelity":"physical","osPlatform":"iOS","productType":"iPhone17,1","udid":"UDID","internalStorageCapacity":5000},"connection":{"pairingState":"paired","state":"connected","transportType":"wired"},"software":{"osVersionNumber":{"stringValue":"27.4"}},"state":{"name":"Test","developerModeStatus":{"enabled":{"mode":1}}}}},
        {"connectionProperties":{"pairingState":"paired","tunnelState":"unavailable"},"hardwareProperties":{"reality":"physical","platform":"iOS","udid":"ABC"},"deviceProperties":{"osVersionNumber":"27.4","developerModeStatus":"disabled"}},
        {"connectionProperties":{"tunnelState":"disconnected","transportType":"sameMachine"},"hardwareProperties":{"reality":"simulated"}}
        ]}});
        let mut d = parse(&json).unwrap();
        assert_eq!(d[0].transport, "wired");
        assert_eq!(d[0].free_bytes, None);
        d[0].validate("26.0", 6000).unwrap();
        assert!(d[1]
            .validate("26.0", 0)
            .unwrap_err()
            .to_string()
            .contains("USB"));
        assert!(d[2].validate("26.0", 0).is_err());
        d[1].state = "available".into();
        assert!(d[1]
            .validate("26.0", 0)
            .unwrap_err()
            .to_string()
            .contains("Developer Mode"));
        let properties = &mut json["result"]["devices"][0]["properties"];
        properties["state"]["availableStorageCapacity"] = Value::from(20);
        properties["connection"]["transportType"] = Value::from("localNetwork");
        let mut d = parse(&json).unwrap();
        assert_eq!(d[0].transport, "localNetwork");
        assert!(d[0].validate("26.0", 21).is_err());
        d[0].pairing = "unpaired".into();
        assert!(d[0].validate("26.0", 0).is_err());
        json["result"]["devices"][0]["properties"]["software"]["osVersionNumber"]["stringValue"] =
            Value::from("18.5");
        let d = parse(&json).unwrap();
        assert!(d[0].validate("26.0", 0).is_err());
    }

    fn idle_coredevice_json(caps: Value, fidelity: &str, pairing: &str, boot_state: &str) -> Value {
        serde_json::json!({
            "result": {
                "devices": [{
                    "identifier": "00000000-0000-4000-8000-000000000003",
                    "capabilities": caps,
                    "properties": {
                        "hardware": {
                            "fidelity": fidelity,
                            "osPlatform": "iOS",
                            "marketingName": "Example Phone",
                            "productType": "iPhone17,1",
                            "udid": "00000000-000000000000003C"
                        },
                        "connection": {
                            "pairingState": pairing,
                            "state": "disconnected",
                            "transportType": "localNetwork"
                        },
                        "software": {
                            "osVersionNumber": { "stringValue": "26.2" }
                        },
                        "state": {
                            "name": "WiFi Phone",
                            "bootState": boot_state,
                            "developerModeStatus": { "enabled": { "mode": 1 } }
                        }
                    }
                }]
            }
        })
    }

    fn connect_device_caps() -> Value {
        serde_json::json!([{
            "featureIdentifier": "com.apple.coredevice.feature.connectdevice",
            "name": "Connect to Device"
        }])
    }

    #[test]
    fn coredevice_idle_paired_physical_with_connectdevice_is_available() {
        let json = idle_coredevice_json(connect_device_caps(), "physical", "paired", "booted");
        let d = parse(&json).unwrap();
        assert_eq!(d.len(), 1);
        assert_eq!(d[0].state, "available");
        assert_eq!(d[0].tunnel, "disconnected");
        assert!(d[0].validate("26.0", 0).is_ok());
    }

    #[test]
    fn coredevice_idle_missing_connectdevice_stays_disconnected() {
        let json = idle_coredevice_json(serde_json::json!([]), "physical", "paired", "booted");
        let d = parse(&json).unwrap();
        assert_eq!(d[0].state, "disconnected");
        assert_eq!(d[0].tunnel, "disconnected");
        assert!(d[0].validate("26.0", 0).is_err());
    }

    #[test]
    fn coredevice_idle_shutdown_stays_disconnected() {
        let json = idle_coredevice_json(connect_device_caps(), "physical", "paired", "shutdown");
        let d = parse(&json).unwrap();
        assert_eq!(d[0].state, "disconnected");
        assert_eq!(d[0].tunnel, "disconnected");
        assert!(d[0].validate("26.0", 0).is_err());
    }

    #[test]
    fn coredevice_idle_simulated_stays_disconnected() {
        let json = idle_coredevice_json(connect_device_caps(), "simulated", "paired", "booted");
        let d = parse(&json).unwrap();
        assert_eq!(d[0].state, "disconnected");
        assert_eq!(d[0].tunnel, "disconnected");
        assert!(d[0].validate("26.0", 0).is_err());
    }

    #[test]
    fn coredevice_idle_unpaired_stays_disconnected() {
        let json = idle_coredevice_json(connect_device_caps(), "physical", "unpaired", "booted");
        let d = parse(&json).unwrap();
        assert_eq!(d[0].state, "disconnected");
        assert_eq!(d[0].tunnel, "disconnected");
        assert!(d[0].validate("26.0", 0).is_err());
    }
}
