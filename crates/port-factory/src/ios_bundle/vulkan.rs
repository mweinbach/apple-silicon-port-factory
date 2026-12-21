//! Dynamic iOS MoltenVK slices only. A static xcframework archive cannot
//! satisfy the guest loader's dlopen contract.
use super::IosTarget;
use crate::steam_library::macho::{checked, inspect};
use anyhow::{ensure, Context, Result};
use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
};

pub(super) const DRIVER: &str = "Frameworks/libMoltenVK.dylib";
const ID: &str = "@rpath/libMoltenVK.dylib";
const MISSING: &str = "the game selects PORT_VULKAN_BACKEND=moltenvk and imports vulkan-1.dll. Supply --moltenvk /path/to/iOS/libMoltenVK.dylib or a dynamic MoltenVK.xcframework (or omit PORT_VULKAN_BACKEND to use the built-in vulkan-metal backend)";

pub(super) fn require_driver(
    root: &Path,
    exe: &Path,
    manifest: &port_manifest::GameManifest,
    present: bool,
) -> Result<()> {
    if present {
        return Ok(());
    }
    let wants_moltenvk = manifest
        .knobs
        .get("PORT_VULKAN_BACKEND")
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("moltenvk"));
    if !wants_moltenvk {
        return Ok(());
    }
    let routes = manifest.routing_table(&[], None);
    let mut pending = vec![exe.to_path_buf()];
    let mut seen = HashSet::new();
    let mut neighbors = HashMap::new();
    let base = root.canonicalize()?;
    let working = manifest
        .working_dir
        .as_ref()
        .map(|p| root.join(p.replace('\\', "/")));
    while let Some(file) = pending.pop() {
        if !seen.insert(file.clone()) {
            continue;
        }
        let bytes = fs::read(&file)?;
        let pe = pe_image::Pe::parse(&bytes)?;
        for import in pe.imports()?.into_iter().chain(pe.delay_imports()?) {
            // Check the actual PE basename before the routing table maps
            // vulkan-1.dll to the internal provider name vulkan_1.dll.
            let name = pe_image::normalize_dll_name(&import.dll);
            ensure!(name != "vulkan-1.dll", "{}: {MISSING}", file.display());
            if routes.is_builtin_override(&name) || name.contains(['/', '\\']) {
                continue;
            }
            let dirs = [file.parent(), exe.parent(), working.as_deref(), Some(root)];
            for dir in dirs.into_iter().flatten() {
                if !neighbors.contains_key(dir) {
                    let mut files = HashMap::new();
                    if dir.is_dir() && dir.canonicalize()?.starts_with(&base) {
                        for entry in fs::read_dir(dir)? {
                            let entry = entry?;
                            if entry.file_type()?.is_file() {
                                files.insert(
                                    entry.file_name().to_string_lossy().to_ascii_lowercase(),
                                    entry.path(),
                                );
                            }
                        }
                    }
                    neighbors.insert(dir.to_owned(), files);
                }
                if let Some(dep) = neighbors[dir].get(&name) {
                    pending.push(dep.clone());
                    break;
                }
            }
        }
    }
    Ok(())
}

fn validate(file: &Path, target: IosTarget, min: &str, staged: bool) -> Result<bool> {
    let arches = checked(Command::new("lipo").arg("-archs").arg(file))?;
    let thin = arches.trim() == "arm64";
    ensure!(
        arches.split_whitespace().any(|a| a == "arm64") && (!staged || thin),
        "expected arm64 MoltenVK, got {arches}"
    );
    let build = checked(
        Command::new("vtool")
            .args(["-arch", "arm64", "-show-build"])
            .arg(file),
    )?;
    let field = |key: &str| {
        build.lines().find_map(|l| {
            let mut w = l.split_whitespace();
            (w.next()? == key).then(|| w.next()).flatten()
        })
    };
    let platform = if target == IosTarget::Device {
        "IOS"
    } else {
        "IOSSIMULATOR"
    };
    ensure!(
        field("platform") == Some(platform),
        "expected {platform} MoltenVK, got {:?}",
        field("platform")
    );
    let version = field("minos").context("missing MoltenVK minos")?;
    ensure!(
        dxil_metal::precompiled::os_version(version)? <= dxil_metal::precompiled::os_version(min)?,
        "MoltenVK requires {version}, app targets {min}"
    );
    let links = inspect(file)?;
    ensure!(
        links.id.is_some() && links.deps.is_empty(),
        "expected a dynamic MoltenVK with only system dependencies, got {:?}",
        links.deps
    );
    let exports = checked(
        Command::new("nm")
            .args(["-arch", "arm64", "-gjU"])
            .arg(file),
    )?;
    ensure!(
        exports.lines().any(|s| s == "_vkGetInstanceProcAddr"),
        "missing vkGetInstanceProcAddr in MoltenVK"
    );
    if staged {
        ensure!(
            links.id.as_deref() == Some(ID),
            "expected install name {ID}"
        );
        checked(
            Command::new("codesign")
                .args(["--verify", "--strict"])
                .arg(file),
        )?;
    }
    Ok(thin)
}

fn slice(src: &Path, target: IosTarget) -> Result<PathBuf> {
    if src.is_file() {
        return Ok(src.to_path_buf());
    }
    let dirs: &[&str] = match target {
        IosTarget::Device => &["ios-arm64"],
        IosTarget::Simulator => &["ios-arm64-simulator", "ios-arm64_x86_64-simulator"],
    };
    dirs.iter()
        .flat_map(|dir| {
            ["libMoltenVK.dylib", "MoltenVK.framework/MoltenVK"]
                .map(|file| src.join(dir).join(file))
        })
        .find(|p| p.is_file())
        .context("no matching dynamic iOS MoltenVK slice. Static .a frameworks cannot be loaded")
}

pub(crate) fn probe_moltenvk(src: &Path) -> Result<()> {
    let file = slice(src, IosTarget::Device)?;
    validate(&file, IosTarget::Device, "26.0", false)?;
    Ok(())
}

pub(super) fn stage(src: &Path, app: &Path, target: IosTarget, min: &str) -> Result<()> {
    let file = slice(src, target)?;
    let thin = validate(&file, target, min, false)?;
    let dst = app.join(DRIVER);
    fs::create_dir_all(dst.parent().unwrap())?;
    if thin {
        crate::bundle_common::clone_or_copy(&file, &dst)?;
    } else {
        checked(
            Command::new("lipo")
                .arg(&file)
                .args(["-thin", "arm64", "-output"])
                .arg(&dst),
        )?;
    }
    crate::bundle_common::set_executable_mode(&dst)?;
    checked(
        Command::new("install_name_tool")
            .args(["-id", ID])
            .arg(&dst),
    )?;
    Ok(())
}

pub(super) fn verify(app: &Path, exe: &Path, target: IosTarget, min: &str) -> Result<()> {
    let file = app.join(DRIVER);
    ensure!(
        file.symlink_metadata()?.is_file() && !app.join("Frameworks").is_symlink(),
        "expected regular embedded MoltenVK"
    );
    validate(&file, target, min, true)?;
    ensure!(
        inspect(exe)?
            .rpaths
            .iter()
            .any(|p| p == "@executable_path/Frameworks"),
        "missing Frameworks rpath"
    );
    Ok(())
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    #[test]
    fn shipped_dll_can_require_vulkan() -> Result<()> {
        use crate::win32_db::test_pe_fixture::build_synthetic_pe;
        let tmp = crate::bundle_common::TempDirGuard::create_unique("mobile-imports")?;
        let exe = tmp.path().join("app.exe");
        fs::write(
            &exe,
            build_synthetic_pe(false, &[0xc3], &[("renderer.dll", &["draw"])], false),
        )?;
        fs::write(
            tmp.path().join("renderer.dll"),
            build_synthetic_pe(
                true,
                &[0xc3],
                &[("VULKAN-1.dll", &["vkCreateInstance"])],
                false,
            ),
        )?;
        let manifest = port_manifest::GameManifest::parse("");
        // Native vulkan-metal requires no external MoltenVK dylib by default.
        require_driver(tmp.path(), &exe, &manifest, false)?;
        let mvk_manifest =
            port_manifest::GameManifest::parse("[knobs]\nPORT_VULKAN_BACKEND = \"moltenvk\"\n");
        assert!(require_driver(tmp.path(), &exe, &mvk_manifest, false)
            .unwrap_err()
            .to_string()
            .contains("--moltenvk"));
        require_driver(tmp.path(), &exe, &mvk_manifest, true)
    }

    #[test]
    fn dynamic_slices_are_platform_specific_and_signed() -> Result<()> {
        let tmp = crate::bundle_common::TempDirGuard::create_unique("mobile-vk")?;
        let src = tmp.path().join("MoltenVK.xcframework");
        let c = tmp.path().join("fixture.c");
        fs::write(&c, "void vkGetInstanceProcAddr(void){}")?;
        for arch in ["x86_64", "arm64"] {
            let desktop = tmp.path().join(format!("desktop-{arch}.dylib"));
            checked(
                Command::new("xcrun")
                    .args(["-sdk", "macosx", "clang", "-arch", arch, "-dynamiclib"])
                    .arg(&c)
                    .arg("-o")
                    .arg(&desktop),
            )?;
            let error = validate(&desktop, IosTarget::Device, "26.0", false).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains(if arch == "x86_64" { "arm64" } else { "IOS" }),
                "{error}"
            );
        }
        for (target, dir) in [
            (IosTarget::Device, "ios-arm64"),
            (IosTarget::Simulator, "ios-arm64-simulator"),
        ] {
            let lib = src.join(dir).join("libMoltenVK.dylib");
            fs::create_dir_all(lib.parent().unwrap())?;
            checked(
                Command::new("xcrun")
                    .args([
                        "-sdk",
                        target.sdk_name(),
                        "clang",
                        "-target",
                        &target.swift_triple("26.0"),
                        "-dynamiclib",
                        "-Wl,-headerpad_max_install_names",
                    ])
                    .arg(&c)
                    .arg("-o")
                    .arg(&lib),
            )?;
            assert_eq!(slice(&src, target)?, lib);
            assert!(validate(&lib, target, "25.0", false).is_err());
            let other = if target == IosTarget::Device {
                IosTarget::Simulator
            } else {
                IosTarget::Device
            };
            assert!(validate(&lib, other, "26.0", false).is_err());
            let app = tmp.path().join(dir);
            stage(&src, &app, target, "26.0")?;
            let dst = app.join(DRIVER);
            checked(
                Command::new("codesign")
                    .args(["--force", "-s", "-"])
                    .arg(&dst),
            )?;
            validate(&dst, target, "26.0", true)?;
            assert!(verify(&app, &lib, target, "26.0").is_err());
            let host = app.join("host");
            let main = app.join("main.c");
            fs::write(&main, "int main(void){return 0;}")?;
            checked(
                Command::new("xcrun")
                    .args([
                        "-sdk",
                        target.sdk_name(),
                        "clang",
                        "-target",
                        &target.swift_triple("26.0"),
                        "-Wl,-rpath,@executable_path/Frameworks",
                    ])
                    .arg(main)
                    .arg("-o")
                    .arg(&host),
            )?;
            verify(&app, &host, target, "26.0")?;
            checked(Command::new("codesign").arg("--remove-signature").arg(&dst))?;
            assert!(validate(&dst, target, "26.0", true).is_err());
        }
        Ok(())
    }
}
