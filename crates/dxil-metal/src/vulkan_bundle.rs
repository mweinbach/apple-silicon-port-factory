//! Additional identity pinned by a signed macOS launcher and Info.plist.
//! The portable store owns stage validation and exact request lookup. This
//! binds it to the *signed* renderer and driver, notices, manifest and any
//! separate Direct3D index. Never infer a driver from the host search path.

use crate::{
    compiler::DEFAULT_MIN_MACOS,
    precompiled,
    pso_manifest::read_regular_file_nofollow,
    spirv_metal::ApplePlatform,
    vulkan_shader::DriverAbi,
    vulkan_store::{digest, Store},
};
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    sync::OnceLock,
};

pub const ROOT: &str = "Resources/VulkanShaders";
pub const STORE: &str = "Store";
pub const NOTICES: &str = "MoltenVK-notices.txt";
pub const DRIVER: &str = "Frameworks/libMoltenVK.dylib";
const RUNNER: &str = "MacOS/port-runner";
const KEY: &str = "<key>PortVulkanPackage</key>";

fn invalid(reason: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason.to_string())
}

fn read(contents: &Path, rel: &str) -> io::Result<Vec<u8>> {
    read_regular_file_nofollow(contents, Path::new(rel))
        .map_err(|e| io::Error::new(e.kind(), format!("{rel}: {e}")))
}

/// The independent plist marker also catches deletion of the entire store
/// when a subprocess invokes the bundled runner without the launcher.
pub fn required(contents: &Path) -> io::Result<bool> {
    let root = contents.join(ROOT);
    if root.is_symlink() || root.try_exists()? {
        return Ok(true);
    }
    let plist = contents.join("Info.plist");
    Ok(plist.try_exists()? && String::from_utf8_lossy(&fs::read(plist)?).contains(KEY))
}

#[derive(Debug)]
pub struct Package {
    pub id: String,
    pub store: Store,
    pub driver: PathBuf,
    pub primary: PathBuf,
    pub abi: DriverAbi,
    pub has_direct3d: bool,
    contents: PathBuf,
    pub renderer_hash: String,
    pub driver_hash: String,
    pub primary_hash: String,
}

impl Package {
    /// Only the packager, after signing the two nested Mach-O files, may
    /// create a new pin. Readers must compare it with the signed declaration.
    pub fn for_signing(contents: &Path, primary: &Path) -> io::Result<Self> {
        let contents = contents.canonicalize()?;
        let notices = read(&contents, &format!("{ROOT}/{NOTICES}"))?;
        if std::str::from_utf8(&notices)
            .map_err(invalid)?
            .trim()
            .is_empty()
            || notices.contains(&0)
        {
            return Err(invalid("expected nonempty UTF-8 MoltenVK notices"));
        }
        let root = contents.join(ROOT);
        for entry in fs::read_dir(&root)? {
            let entry = entry?;
            if entry.file_name() != STORE && entry.file_name() != NOTICES {
                return Err(invalid(format!(
                    "unexpected Vulkan resource {}",
                    entry.path().display()
                )));
            }
        }
        let store = Store::open(&root.join(STORE))?;
        let target = store.target();
        let [major, minor, _] = precompiled::os_version(DEFAULT_MIN_MACOS)?;
        if target.platform != ApplePlatform::MacOS || target.min_os > (major, minor) {
            return Err(invalid(format!(
                "Vulkan target {} is incompatible with this macOS {DEFAULT_MIN_MACOS} app",
                store.inventory().target
            )));
        }
        let mut groups = store.inventory().groups.values();
        let abi = groups
            .next()
            .ok_or_else(|| invalid("empty Vulkan store"))?
            .request
            .driver
            .clone();
        if groups.any(|g| g.request.driver != abi) {
            return Err(invalid(
                "Vulkan store requests require different driver configurations",
            ));
        }

        let cache = contents.join("Resources/ShaderCache");
        if !fs::symlink_metadata(&cache)?.is_dir() {
            return Err(invalid("expected an app-local ShaderCache directory"));
        }
        let has_direct3d = precompiled::macos_inventory_required(&cache)?;
        let direct3d = if has_direct3d {
            // The caller independently verifies/activates that entire profile.
            digest(&read(
                &contents,
                &format!("Resources/ShaderCache/{}", precompiled::INDEX),
            )?)
        } else {
            if fs::read_dir(&cache)?.next().is_some() {
                return Err(invalid(
                    "unexpected unsealed ShaderCache in Vulkan-only app",
                ));
            }
            String::new()
        };
        if primary.as_os_str().is_empty()
            || !primary
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
        {
            return Err(invalid(
                "expected a relative primary PE under Resources/Game",
            ));
        }
        let rel = Path::new("Resources/Game").join(primary);
        let primary_hash = digest(&read_regular_file_nofollow(&contents, &rel)?);
        let primary = contents.join(rel);
        let renderer_hash = digest(&read(&contents, RUNNER)?);
        let driver_hash = digest(&read(&contents, DRIVER)?);
        let manifest = digest(&read(&contents, "Resources/game.toml")?);
        let notices = digest(&notices);
        let id = digest(format!(
            "port-vulkan-package-v1\n{}\n{renderer_hash}\n{driver_hash}\n{primary_hash}\n{manifest}\n{notices}\n{direct3d}\n",
            store.id()
        ).as_bytes());
        Ok(Self {
            id,
            store,
            driver: contents.join(DRIVER),
            primary,
            primary_hash,
            abi,
            has_direct3d,
            contents,
            renderer_hash,
            driver_hash,
        })
    }

    /// The factory emits this exact field in its generated XML plist.
    pub fn plist_entry(&self) -> String {
        format!("{KEY}<string>{}</string>", self.id)
    }

    pub fn verify(contents: &Path, primary: &Path) -> io::Result<Self> {
        let package = Self::for_signing(contents, primary)?;
        let plist = String::from_utf8(read(contents, "Info.plist")?).map_err(invalid)?;
        if plist.matches(KEY).count() != 1 || !plist.contains(&package.plist_entry()) {
            return Err(invalid(
                "Vulkan package pin mismatch in Info.plist. Restore the signed app",
            ));
        }
        const MIN: &str = "<key>LSMinimumSystemVersion</key>";
        if plist.matches(MIN).count() != 1
            || !plist.split_once(MIN).is_some_and(|(_, s)| {
                s.trim_start()
                    .starts_with(&format!("<string>{DEFAULT_MIN_MACOS}</string>"))
            })
        {
            return Err(invalid("unexpected Vulkan app deployment in Info.plist"));
        }
        Ok(package)
    }

    pub fn description(&self) -> String {
        let inv = self.store.inventory();
        format!(
            "package={} inventory={} target={} groups={} stages={} renderer_sha256={} driver_sha256={} pe_sha256={} abi={:?}",
            self.id, self.store.id(), inv.target, inv.groups.len(),
            inv.groups.values().map(|g| g.stages.len()).sum::<usize>(),
            self.renderer_hash, self.driver_hash, self.primary_hash, self.abi,
        )
    }

    /// Device preflight checks the actual Metal loader and entry kinds. Only
    /// the guest has the full Vulkan pipeline state required for a real link.
    #[cfg(feature = "metal")]
    pub fn verify_libraries(&self) -> io::Result<String> {
        use objc2_foundation::NSString;
        use objc2_metal::{
            MTLCreateSystemDefaultDevice, MTLDevice, MTLFunction, MTLFunctionType, MTLLibrary,
        };
        let device = MTLCreateSystemDefaultDevice().ok_or_else(|| invalid("no Metal device"))?;
        let root = self.contents.join(ROOT).join(STORE);
        for group in self.store.inventory().groups.values() {
            for (stage, artifact) in group.request.stages.iter().zip(&group.stages) {
                let file = root.join(format!("{}.metallib", artifact.metallib_sha256));
                objc2::rc::autoreleasepool(|_| {
                    let library =
                        crate::pso_cache::library_from_file(&device, &file).map_err(invalid)?;
                    let name = NSString::from_str(&artifact.info.metal_entry);
                    let function = library
                        .newFunctionWithName(&name)
                        .ok_or_else(|| invalid(format!("missing Vulkan Metal entry {name}")))?;
                    if !matches!(
                        (stage.stage, function.functionType()),
                        (1, MTLFunctionType::Vertex)
                            | (16, MTLFunctionType::Fragment)
                            | (32, MTLFunctionType::Kernel)
                    ) {
                        return Err(invalid(format!("wrong Vulkan Metal stage for {name}")));
                    }
                    Ok::<(), io::Error>(())
                })?;
            }
        }
        Ok(device.name().to_string())
    }
}

static ACTIVE: OnceLock<Package> = OnceLock::new();

pub fn active() -> Option<&'static Package> {
    ACTIVE.get()
}

/// Call after applying manifest defaults, before opening any shader cache,
/// loading MoltenVK or clearing the optional deployment override for Direct3D.
pub fn activate_for_executable(
    exe: &Path,
    pin: Option<&str>,
    manifest: Option<&Path>,
    primary: Option<&str>,
) -> io::Result<()> {
    let dir = exe
        .parent()
        .ok_or_else(|| invalid("missing runner directory"))?;
    if pin.is_none() && dir.file_name().is_none_or(|n| n != "MacOS") {
        return Ok(());
    }
    let contents = dir
        .parent()
        .ok_or_else(|| invalid("missing Contents directory"))?;
    if pin.is_none() && !required(contents)? {
        return Ok(());
    }
    let primary = primary.ok_or_else(|| invalid("missing packaged exe in game.toml"))?;
    let package = Package::verify(contents, Path::new(primary))?;
    #[cfg(all(feature = "metal", target_os = "macos"))]
    {
        let os = objc2_foundation::NSProcessInfo::processInfo().operatingSystemVersion();
        let [major, minor, patch] = precompiled::os_version(DEFAULT_MIN_MACOS)?;
        if (os.majorVersion, os.minorVersion, os.patchVersion)
            < (major as isize, minor as isize, patch as isize)
        {
            return Err(invalid(format!(
                "this app requires macOS {DEFAULT_MIN_MACOS}"
            )));
        }
    }
    if pin.is_some_and(|id| id != package.id) {
        return Err(invalid("launcher and Vulkan package disagree"));
    }
    if exe.canonicalize()? != package.contents.join(RUNNER)
        || manifest.map(Path::canonicalize).transpose()?.as_ref()
            != Some(&package.contents.join("Resources/game.toml"))
    {
        return Err(invalid(
            "Vulkan package requires its own renderer and game.toml",
        ));
    }
    if env::var_os("PORT_SHADER_TARGET").is_some() {
        package
            .store
            .require_target(crate::native::native_target().map_err(invalid)?)?;
    }

    // Set before dlopen, including for direct runner and child invocations.
    // The bridge uses ACTIVE itself for the mode, driver and store, regardless
    // of later changes to environment variables or the working directory.
    env::set_var("PORT_VULKAN_SHADER_MODE", "cache-only");
    env::set_var(
        "PORT_VULKAN_SHADER_STORE",
        package.contents.join(ROOT).join(STORE),
    );
    env::set_var("PORT_VULKAN_DYLIB", &package.driver);
    env::set_var(
        "MVK_CONFIG_USE_METAL_ARGUMENT_BUFFERS",
        if package.abi.argument_buffers {
            "1"
        } else {
            "0"
        },
    );
    env::set_var(
        "MVK_CONFIG_SHADER_CONVERSION_FLIP_VERTEX_Y",
        if package.abi.flip_y { "1" } else { "0" },
    );
    env::set_var("PORT_SHADER_BACKEND", "cache-only");
    env::set_var("AW2_SHADER_BACKEND", "cache-only");
    if !package.has_direct3d {
        for prefix in ["PORT", "AW2"] {
            for suffix in [
                "SHADER_CACHE",
                "SHADER_MANIFEST",
                "PSO_MANIFEST",
                "PREWARM_SHADERS",
            ] {
                env::set_var(format!("{prefix}_{suffix}"), "0");
            }
        }
        env::set_var("PORT_SHADER_CACHE_FALLBACK", "0");
        for key in [
            "PORT_SHADER_MANIFEST_FALLBACK",
            "PORT_PSO_MANIFEST_FALLBACK",
            "PORT_PRECOMPILED_EXPORT_REFLECTION",
            "PORT_METAL_UTILITY_EXPORT",
            "PORT_METAL_PIPELINE_EXPORT",
            "PORT_SHADERD",
            "AW2_SHADERD",
            "METAL_IRCONVERTER_DYLIB",
            "AW2_DXILCONV",
            "PORT_SHADER_SELECTION",
        ] {
            env::remove_var(key);
        }
    }
    ACTIVE
        .set(package)
        .map_err(|_| invalid("Vulkan package already installed"))
}
