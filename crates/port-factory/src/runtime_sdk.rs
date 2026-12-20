//! Runtime inventory checks consistency. Distribution must independently authenticate the SDK.
use crate::bundle_codesign::{hex_encode, sha256_file};
use anyhow::{bail, ensure, Context, Result};
use dxil_metal::native::{recorded_native_namespace, COMPILER_ID, SDK_SHADER_ABI};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    env, fs,
    io::Read,
    path::{Path, PathBuf},
    process::Command,
};

const MANIFEST: &str = "sdk-manifest.json";

pub fn is_sdk(root: &Path) -> bool {
    root.join(MANIFEST).is_file()
}
pub fn checkout(root: &Path) -> bool {
    root.join("Cargo.toml").is_file() && root.join("crates/win32-rt").is_dir()
}

pub fn env_path(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
}

fn discover(
    exe: &Path,
    cwd: &Path,
    sdk: Option<PathBuf>,
    workspace: Option<PathBuf>,
) -> Result<PathBuf> {
    let bin = exe.parent().context("missing executable directory")?;
    if let Some(dir) = sdk.or_else(|| {
        [
            bin.join("../Resources/Runtime"),
            bin.join("Runtime"),
            bin.join(".."),
        ]
        .into_iter()
        .find(|p| is_sdk(p))
    }) {
        ensure!(
            is_sdk(&dir),
            "missing {MANIFEST} in {}. Select a complete --runtime-sdk DIR",
            dir.display()
        );
        return Ok(dir.canonicalize()?);
    }
    if let Some(dir) = workspace {
        ensure!(
            checkout(&dir) || dir.join("db/win32_apis.tsv").is_file(),
            "invalid --workspace {}. Expected a checkout or db/win32_apis.tsv",
            dir.display()
        );
        return Ok(dir.canonicalize()?);
    }
    cwd.ancestors()
        .chain(bin.ancestors())
        .find(|p| checkout(p))
        .map(Path::to_owned)
        .context("No Runtime SDK or checkout found. Pass --runtime-sdk DIR or --workspace DIR")
}

pub fn resolve(sdk: Option<PathBuf>, workspace: Option<PathBuf>) -> Result<PathBuf> {
    discover(
        &env::current_exe()?,
        &env::current_dir()?,
        sdk.or_else(|| env_path("PORT_RUNTIME_SDK")),
        workspace
            .or_else(|| env_path("PORT_WORKSPACE"))
            .or_else(|| env_path("PORT_FACTORY_WORKSPACE")),
    )
}

#[derive(Deserialize)]
struct File {
    size: u64,
    sha256: String,
}
#[derive(Deserialize)]
pub struct Manifest {
    schema_version: u32,
    pub sdk_version: String,
    git_commit: String,
    shader_namespace: String,
    native_compiler_id: String,
    metal_toolchain_id: String,
    min_macos: String,
    min_ios: String,
    pub targets: Vec<String>,
    files: BTreeMap<String, File>,
}

impl Manifest {
    fn read(root: &Path) -> Result<Self> {
        let bytes = fs::read(root.join(MANIFEST))
            .with_context(|| format!("reading {MANIFEST} in {}", root.display()))?;
        let m: Self = serde_json::from_slice(&bytes).context("invalid sdk-manifest.json")?;
        ensure!(
            m.schema_version == 1
                && !m.sdk_version.is_empty()
                && m.git_commit.len() == 40
                && m.git_commit.bytes().all(|c| c.is_ascii_hexdigit())
                && m.min_macos == "27.0"
                && m.min_ios == "26.0",
            "unsupported Runtime SDK schema, version or deployment target"
        );
        let tools = u128::from_str_radix(&m.metal_toolchain_id, 16)?;
        ensure!(
            m.native_compiler_id == COMPILER_ID
                && m.shader_namespace == recorded_native_namespace(COMPILER_ID, tools),
            "Runtime SDK shader_namespace or native compiler mismatch"
        );
        Ok(m)
    }
    fn check(&self, name: &str, path: &Path) -> Result<()> {
        let f = self
            .files
            .get(name)
            .with_context(|| format!("missing Runtime SDK inventory entry {name}"))?;
        ensure!(
            f.size > 0
                && path.metadata()?.len() == f.size
                && hex_encode(&sha256_file(path)?) == f.sha256,
            "Runtime SDK size or SHA-256 mismatch for {name}"
        );
        Ok(())
    }
}

pub fn artifact(root: &Path, name: &str, external: Option<PathBuf>) -> Result<PathBuf> {
    let file = external.unwrap_or_else(|| root.join(name));
    ensure!(
        file.is_file(),
        "missing {name} at {}. Install an SDK with this target",
        file.display()
    );
    if is_sdk(root) {
        Manifest::read(root)?.check(name, &file)?;
    }
    Ok(file.canonicalize()?)
}

// Check both markers even for iOS archives, which cannot be executed on the host.
fn check_abi(file: &Path, target: &str) -> Result<()> {
    let mut input = fs::File::open(file)?;
    #[cfg(all(target_arch = "aarch64", target_os = "macos"))]
    let version = x86_runtime::emu::exec_mem::STATIC_AOT_DESC_VERSION;
    #[cfg(not(all(target_arch = "aarch64", target_os = "macos")))]
    let version = 6;
    let marker = format!("aspf-loader-aot{version}:{target}");
    let mut buf = vec![0; 256 * 1024];
    let (mut shader, mut loader, mut keep) = (false, false, 0);
    loop {
        let n = input.read(&mut buf[keep..])?;
        if n == 0 {
            bail!(
                "loader ABI or shader_namespace mismatch in {}",
                file.display()
            )
        }
        let end = n + keep;
        shader |= memchr::memmem::find(&buf[..end], SDK_SHADER_ABI.as_bytes()).is_some();
        loader |= memchr::memmem::find(&buf[..end], marker.as_bytes()).is_some();
        if shader && loader {
            return Ok(());
        }
        keep = end.min(SDK_SHADER_ABI.len());
        buf.copy_within(end - keep..end, 0);
    }
}

pub fn verify(root: &Path) -> Result<Manifest> {
    let root = root.canonicalize()?;
    let m = Manifest::read(&root)?;
    for name in [
        "bin/d3d12-replay",
        "bin/vulkan-program",
        "bin/vulkan-store",
        "bin/native-coverage",
        "bin/standalone-coverage",
        "bin/vulkan-coverage",
        "bin/portable_selection",
        "bin/shader_inputs",
        "bin/port-factory",
        "bin/port-runner",
        "bin/port-game-launcher",
        "bin/dxil-metald",
        "db/win32_apis.tsv",
        "db/ops_x86_to_arm64.tsv",
        "db/isa_coverage.tsv",
        "db/wine12_exports.tsv",
        "db/shader_formats.tsv",
        "db/game_profiles.tsv",
        "db/compatibility.tsv",
        "db/stub_inventory.tsv",
        "ios/PortHost/PortHost.xcodeproj/project.pbxproj",
        "ios/PortHost/Info.plist",
        "ios/PortHost/PortHost.entitlements",
        "ios/PortHost/PortHost-Bridging-Header.h",
        "ios/PortHost/PortHostApp.swift",
        "ios/PortHost/MetalSurfaceView.swift",
        "ios/PortHost/KeyboardBridge.swift",
        "ios/PortHost/PhoneHaptics.swift",
        "ios/PortHost/TouchOverlayView.swift",
        "licenses/LICENSE-LGPL-2.1",
    ] {
        ensure!(
            m.files.contains_key(name),
            "missing required SDK entry {name}"
        );
    }
    crate::compatibility::validate_catalog(&fs::read_to_string(root.join("db/compatibility.tsv"))?)?;
    ensure!(
        m.files
            .keys()
            .any(|k| k.starts_with("games/") && k.ends_with("/game.toml")),
        "missing game manifests"
    );
    ensure!(
        m.targets.iter().any(|t| t == "macos"),
        "missing macos target"
    );
    for t in &m.targets {
        ensure!(
            matches!(t.as_str(), "macos" | "ios" | "ios-sim")
                && m.files.contains_key(&format!("lib/{t}/libport_loader.a")),
            "invalid or missing SDK target {t}"
        );
    }
    // Only indexed inputs may participate in manifest lookup or tool discovery.
    let mut pending = vec![root.clone()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let file = entry.path();
            if entry.file_type()?.is_dir() {
                pending.push(file);
                continue;
            }
            let rel = file
                .strip_prefix(&root)?
                .to_str()
                .context("non-UTF8 SDK filename")?;
            ensure!(
                entry.file_type()?.is_file() && (rel == MANIFEST || m.files.contains_key(rel)),
                "unrecorded SDK file {rel}"
            );
        }
    }
    for name in m.files.keys() {
        let file = root.join(name);
        ensure!(
            name.split('/').all(|p| !matches!(p, "" | "." | ".."))
                && file.is_file()
                && file.canonicalize()? == file,
            "missing or invalid Runtime SDK file {name}"
        );
        m.check(name, &file)?;
        let bin = name.starts_with("bin/");
        if bin {
            #[cfg(target_os = "macos")]
            crate::steam_library::macho::check_image(&file)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                ensure!(
                    file.metadata()?.permissions().mode() & 0o111 != 0,
                    "not executable: {name}"
                );
            }
        } else if name.ends_with(".a") {
            ensure!(
                Command::new("/usr/bin/lipo")
                    .arg(&file)
                    .args(["-verify_arch", "arm64"])
                    .output()?
                    .status
                    .success(),
                "missing arm64 slice in {name}"
            );
        }
        match name.as_str() {
            "bin/port-runner" => check_abi(&file, "macos")?,
            n if n.ends_with(".a") => {
                let t = n.split('/').nth(1).context("missing SDK platform")?;
                ensure!(m.targets.iter().any(|v| v == t), "undeclared target {t}");
                check_abi(&file, if t == "ios" { "ios-device" } else { t })?;
            }
            _ => {}
        }
    }
    Ok(m)
}

pub fn info(root: &Path) -> Result<Value> {
    if is_sdk(root) {
        let m = verify(root)?;
        Ok(
            json!({
                "mode": "sdk", "path": root, "verified": true,
                "sdk_version": m.sdk_version, "git_commit": m.git_commit,
                "shader_namespace": m.shader_namespace, "native_compiler_id": m.native_compiler_id,
                "targets": m.targets, "files": m.files.len()
            }),
        )
    } else {
        use dxil_metal::spirv_metal::{MetalTarget, MetalToolchain};
        let tools = MetalToolchain::discover(MetalTarget::macos(27, 0))
            .ok()
            .map(|v| v.fingerprint());
        let commit = Command::new("git")
            .current_dir(root)
            .args(["rev-parse", "HEAD"])
            .output()
            .ok()
            .filter(|v| v.status.success())
            .map(|v| String::from_utf8_lossy(&v.stdout).trim().to_owned());
        Ok(
            json!({
                "mode": "workspace", "path": root, "verified": false, "targets": [],
                "git_commit": commit, "sdk_version": env!("CARGO_PKG_VERSION"),
                "native_compiler_id": COMPILER_ID,
                "metal_toolchain_id": tools.map(|v|format!("{v:032x}")),
                "shader_namespace": tools.map(|v| recorded_native_namespace(COMPILER_ID,v))
            }),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn no_build_machine_fallback() {
        let tmp = crate::bundle_common::TempDirGuard::create_unique("sdk-root").unwrap();
        let cwd = tmp.path();
        let exe = cwd.join("Contents/MacOS/port-factory");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        assert!(discover(&exe, cwd, None, None).is_err());
        let sdk = cwd.join("Contents/Resources/Runtime");
        fs::create_dir_all(&sdk).unwrap();
        fs::write(sdk.join(MANIFEST), "{}").unwrap();
        assert_eq!(
            discover(&exe, cwd, None, None).unwrap(),
            sdk.canonicalize().unwrap()
        );
        assert!(verify(&sdk).is_err());
    }
}
