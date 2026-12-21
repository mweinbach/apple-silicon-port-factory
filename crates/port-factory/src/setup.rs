//! Local prerequisites and unprivileged installation of Apple's signed MSC package.
use crate::{
    bundle_common::TempDirGuard,
    runtime_sdk::{self, env_path},
    steam_library::{self, FrameworkDiscoveryEnv},
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

const LIB: &str = "lib/libmetalirconverter.dylib";
const SYMBOL: &str = "_IRCompilerSetSampleMask";

fn run(cmd: &mut Command) -> Result<String> {
    let out = cmd.output().with_context(|| format!("running {cmd:?}"))?;
    ensure!(
        out.status.success(),
        "{cmd:?}: {}",
        String::from_utf8_lossy(if out.stderr.is_empty() {
            &out.stdout
        } else {
            &out.stderr
        })
        .trim()
    );
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn msc_path() -> Option<PathBuf> {
    env_path("METAL_IRCONVERTER_DYLIB")
        .or_else(|| env_path("HOME").map(|p| p.join(".local/opt/metal-shaderconverter").join(LIB)))
}
fn symbol(file: &Path) -> Result<()> {
    let exports = run(Command::new("/usr/bin/nm")
        .args(["-arch", "arm64", "-gjU"])
        .arg(file))?;
    ensure!(
        exports.lines().any(|s| s.trim() == SYMBOL),
        "incompatible MSC. Missing IRCompilerSetSampleMask"
    );
    Ok(())
}
pub(crate) fn require_msc() -> Result<()> {
    let file = msc_path().filter(|p| p.is_file()).context(
        "missing libmetalirconverter.dylib. Run install-msc <pkg> or set METAL_IRCONVERTER_DYLIB",
    )?;
    symbol(&file).context("Install Metal Shader Converter 4.0.1 with install-msc <pkg>")
}

fn probe(
    id: &str,
    name: &str,
    required: &[&str],
    path: Option<&Path>,
    result: Result<Option<String>>,
    remedy: &str,
) -> Value {
    let (status, version, detail) = match result {
        Ok(version) => ("ok", version, String::new()),
        Err(e) => (
            if path.is_some_and(Path::exists) {
                "incompatible"
            } else {
                "missing"
            },
            None,
            format!("{e:#}"),
        ),
    };
    json!({
        "id": id, "name": name, "required_for": required,
        "path": path, "status": status, "version": version, "detail": detail,
        "remediation": if status=="ok" {""} else {remedy}
    })
}

pub fn check(root: Result<PathBuf>) -> Value {
    let mut rows = Vec::new();
    let dir = root.as_deref().ok();
    let sdk = dir
        .filter(|p| runtime_sdk::is_sdk(p))
        .context("Runtime SDK not found")
        .and_then(runtime_sdk::verify);
    let targets = sdk.as_ref().map(|s| s.targets.clone()).unwrap_or_default();
    let mac = sdk.is_ok();
    let ios = targets.iter().any(|t| t == "ios");
    let mut row = probe(
        "runtime_sdk",
        "Runtime SDK",
        &["macos", "ios"],
        dir.filter(|p| runtime_sdk::is_sdk(p)),
        sdk.map(|m| Some(m.sdk_version)),
        "Choose a complete --runtime-sdk directory",
    );
    row["targets"] = json!(targets);
    row["verified"] = json!(mac);
    rows.push(row);
    let selected = run(Command::new("xcode-select").arg("-p"))
        .ok()
        .map(PathBuf::from);
    let xcrun = |args: &[&str]| run(Command::new("xcrun").args(args));
    let dev = xcrun(&["--find", "devicectl"]);
    let phone = xcrun(&["--sdk", "iphoneos", "--show-sdk-path"]);
    let os = xcrun(&["--sdk", "macosx", "--show-sdk-path"]);
    let xcode = run(Command::new("xcodebuild").arg("-version"));
    let usb = selected.is_some() && dev.is_ok() && xcode.is_ok();
    let ios_tools = xcode.is_ok() && phone.is_ok();
    let os_tools = os.is_ok();
    let mut x = probe(
        "xcode",
        "Xcode",
        &["ios", "usb"],
        selected.as_deref(),
        xcode.and_then(|v| {
            ensure!(
                usb && os_tools && ios_tools,
                "incomplete Xcode tool installation"
            );
            Ok(Some(v))
        }),
        "Install Xcode and select its Developer directory",
    );
    x["devicectl"] = json!(dev.ok());
    x["iphoneos"] = json!(phone.ok());
    x["macosx"] = json!(os.ok());
    let ready_device = usb
        && crate::ios_bundle::device::list().is_ok_and(|devices| {
            devices
                .iter()
                .any(|d| d.transport == "wired" && d.validate("26.0", 0).is_ok())
        });
    x["usb_device_ready"] = json!(ready_device);
    rows.push(x);
    let mut clang = false;
    let mut metal = false;
    for (id, tool) in [("clt_clang", "clang"), ("metal_toolchain", "metal")] {
        let path = xcrun(&["--find", tool]).ok().map(PathBuf::from);
        let result = xcrun(&[tool, "--version"]).and_then(|s| {
            if tool == "metal" {
                xcrun(&["metallib", "--version"])?;
            }
            Ok(s.lines().next().map(str::to_owned))
        });
        if tool == "clang" {
            clang = result.is_ok()
        } else {
            metal = result.is_ok()
        }
        rows.push(probe(
            id,
            tool,
            if tool == "clang" {
                &["macos", "ios"]
            } else {
                &["macos_sealed", "macos_unsealed", "ios_sealed"]
            },
            path.as_deref(),
            result,
            if tool == "clang" {
                "Install Xcode command line tools"
            } else {
                "Install Metal Toolchain in Xcode Components"
            },
        ));
    }
    let msc = msc_path();
    let result = require_msc().map(|_| {
        msc.as_deref().and_then(|p| {
            let resolved = p.canonicalize().ok()?;
            resolved
                .parent()?
                .parent()?
                .file_name()?
                .to_str()?
                .strip_prefix("metal-shaderconverter-")
                .map(str::to_owned)
        })
    });
    let converter = result.is_ok();
    let mut row = probe(
        "metal_shader_converter",
        "Metal Shader Converter",
        &["msc_reference_opt_in"],
        msc.as_deref(),
        result,
        "Optional for MSC reference comparisons. ASPF uses its built-in shader converter by default.",
    );
    row["optional"] = json!(true);
    row["has_sample_mask"] = json!(converter);
    rows.push(row);
    let env = FrameworkDiscoveryEnv::from_process_env();
    let first = |v: Vec<PathBuf>| v.into_iter().find(|p| p.is_file());
    let vk = env_path("PORT_IOS_MOLTENVK").or_else(|| {
        env.home
            .as_ref()
            .map(|h| h.join(".local/lib/ios/libMoltenVK.dylib"))
            .filter(|p| p.exists())
    });
    for (id, name, req, file) in [
        (
            "dxilconv",
            "DXIL converter",
            "msc_dxbc_reference_opt_in",
            first(steam_library::dxilconv_candidates(
                dir.unwrap_or(Path::new(".")),
                &env,
            )),
        ),
        (
            "moltenvk_macos",
            "MoltenVK for macOS",
            "macos_vulkan",
            first(steam_library::moltenvk_candidates(&env)),
        ),
        ("moltenvk_ios", "MoltenVK for iOS", "ios_vulkan", vk),
        (
            "depot_downloader",
            "DepotDownloader",
            "steam",
            steam_library::find_depot_downloader(),
        ),
        (
            "legendary",
            "Legendary",
            "epic",
            crate::store::tools::legendary(),
        ),
    ] {
        let result = file
            .as_deref()
            .filter(|p| p.exists())
            .context("not found")
            .and_then(|p| {
                match id {
                    "moltenvk_ios" => crate::ios_bundle::probe_moltenvk(p)?,
                    "moltenvk_macos" | "dxilconv" => {
                        run(Command::new("lipo").arg(p).args(["-verify_arch", "arm64"]))?;
                    }
                    _ => {
                        use std::os::unix::fs::PermissionsExt;
                        ensure!(
                            p.is_file() && p.metadata()?.permissions().mode() & 0o111 != 0,
                            "not executable"
                        );
                    }
                }
                Ok(None)
            });
        let mut row = probe(
            id,
            name,
            &[req],
            file.as_deref(),
            result,
            &format!("Install {name} for {req}"),
        );
        if id == "dxilconv" {
            row["optional"] = json!(true);
            if row["status"] != "ok" {
                row["remediation"] = json!("Optional for MSC reference comparisons of SM4/5 shaders. Native DXBC is built in.");
            }
        }
        rows.push(row);
    }
    json!({"prerequisites":rows,"can_build_macos_sealed":mac && os_tools && clang && metal,
        "can_build_macos_unsealed":mac && os_tools && clang && metal,
        "can_build_ios_sealed":ios && ios_tools && clang && metal,"can_deploy_ios_usb":ready_device && ios_tools,
        "requires_rust":false,"requires_python":false})
}

fn payload(dir: &Path) -> Result<Option<PathBuf>> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let p = entry.path();
        if entry.file_name() == "Payload" && p.join("usr/local").join(LIB).is_file() {
            return Ok(Some(p.join("usr/local")));
        }
        if let Some(found) = payload(&p)? {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

pub fn install(pkg: &Path, dest: Option<&Path>) -> Result<Value> {
    ensure!(pkg.is_file(), "missing Apple MSC package {}", pkg.display());
    let pkg = pkg.canonicalize()?;
    let signature = run(Command::new("/usr/sbin/pkgutil")
        .arg("--check-signature")
        .arg(&pkg))
    .context("MSC requires a package signed by Apple")?;
    ensure!(
        signature
            .lines()
            .any(|l| l.trim() == "Status: signed Apple Software"),
        "expected signed Apple Software"
    );
    let temp = TempDirGuard::create_unique("msc-expand")?;
    use std::os::unix::fs::{symlink, PermissionsExt};
    fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o700))?;
    let expanded = temp.path().join("expanded");
    run(Command::new("/usr/sbin/pkgutil")
        .arg("--expand-full")
        .arg(pkg)
        .arg(&expanded))?;
    let src = payload(&expanded)?
        .context("missing MSC Payload/usr/local/lib/libmetalirconverter.dylib")?;
    symbol(&src.join(LIB))?;
    let output = run(Command::new(src.join("bin/metal-shaderconverter")).arg("--version"))?;
    let ver = output
        .lines()
        .find(|s| s.contains("version"))
        .and_then(|l| l.split_whitespace().last())
        .filter(|v| v.split('.').all(|p| p.parse::<u32>().is_ok()))
        .context("invalid MSC version")?;
    let dst = match dest {
        Some(dir) => std::path::absolute(dir)?,
        None => env_path("HOME")
            .context("HOME unset. Specify --dest")?
            .join(format!(".local/opt/metal-shaderconverter-{ver}")),
    };
    let link = dst.with_file_name("metal-shaderconverter");
    ensure!(
        link != dst && (link.is_symlink() || !link.exists()),
        "expected a versioned destination and a replaceable symlink"
    );
    ensure!(
        !dst.is_symlink() && (!dst.exists() || dst.join(LIB).is_file()),
        "refusing to overwrite an unrelated destination"
    );
    let stage = TempDirGuard::beside(&dst)?;
    let new = stage.path().join("new");
    fs::create_dir(&new)?;
    for dir in ["bin", "include", "lib", "share"] {
        run(Command::new("/bin/cp")
            .arg("-R")
            .arg(src.join(dir))
            .arg(&new))?;
    }
    symbol(&new.join(LIB))?;
    let alias = stage.path().join("current");
    symlink(&dst, &alias)?;
    crate::bundle_common::publish_directory(&new, &dst)?;
    fs::rename(alias, &link)?;
    Ok(
        json!({"path":dst,"version":ver,"link":link,"verified_symbol":"IRCompilerSetSampleMask","verified":true}),
    )
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    #[test]
    fn reject_unsigned_before_staging_and_probe_symbol() -> Result<()> {
        let tmp = TempDirGuard::create_unique("msc-check")?;
        let dst = tmp.path().join("install");
        let file = tmp.path().join("fixture.pkg");
        assert!(install(&file, Some(&dst)).is_err());
        run(Command::new("/usr/bin/pkgbuild")
            .args([
                "--nopayload",
                "--identifier",
                "org.portfactory.fixture",
                "--version",
                "1",
            ])
            .arg(&file))?;
        let error = install(&file, Some(&dst)).unwrap_err();
        assert!(error.to_string().contains("signed by Apple"));
        assert!(!dst.exists());
        for (name, ok) in [("other", false), ("IRCompilerSetSampleMask", true)] {
            let src = tmp.path().join("probe.c");
            fs::write(&src, format!("void {name}(void) {{}}"))?;
            run(Command::new("clang")
                .arg("-dynamiclib")
                .arg(src)
                .arg("-o")
                .arg(&file))?;
            let status = probe(
                "metal_shader_converter",
                "MSC",
                &[],
                Some(&file),
                symbol(&file).map(|_| None),
                "install-msc",
            );
            assert_eq!(status["status"], if ok { "ok" } else { "incompatible" });
        }
        Ok(())
    }
}
