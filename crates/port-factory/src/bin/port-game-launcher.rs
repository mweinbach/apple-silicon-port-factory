#[path = "../launcher_metadata.rs"]
mod launcher_metadata;
use port_manifest::bundle_paths;

fn main() -> anyhow::Result<()> {
    let current_exe = std::env::current_exe()?.canonicalize()?;
    let macos_dir = current_exe.parent().expect("Contents/MacOS");
    let contents_dir = macos_dir.parent().expect("Contents");
    let resources_dir = contents_dir.join("Resources");
    let meta: launcher_metadata::LauncherMetadata =
        serde_json::from_slice(&std::fs::read(resources_dir.join("launcher.json"))?)?;
    let vulkan_package = meta.vulkan.as_str();
    let direct_vulkan = !vulkan_package.is_empty();
    let frameworks_dir = contents_dir.join("Frameworks");

    let bundled_manifest = resources_dir.join("game.toml");
    let bundled_aot_dir = resources_dir.join("AotCache");
    let bundled_registry_tsv = resources_dir.join("steam_registry.tsv");
    let bundled_shaderd = macos_dir.join("dxil-metald");
    let bundled_msc = frameworks_dir.join("libmetalirconverter.dylib");
    let bundled_dxilconv = frameworks_dir.join("libdxilconv.dylib");
    let bundled_moltenvk = frameworks_dir.join("libMoltenVK.dylib");
    let shader_namespace: &str = meta.namespace.as_str();
    let shader_compiler: &str = meta.compiler.as_str();
    let shader_profile: &str = meta.profile.as_str();
    let precompiled = !shader_namespace.is_empty() || direct_vulkan;

    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--aot-info") {
        println!(
            "=== Native ARM64 Game Bundle Launcher: {} ===",
            meta.title.as_str()
        );
        println!("  Store                  : {}", meta.store.as_str());
        println!("  AppID                  : {}", meta.app_id.as_str());
        println!("  Steam AppID            : {}", meta.steam_id.as_str());
        println!("  Original PE Executable : {}", meta.exe_rel.as_str());
        println!(
            "  Preferred ImageBase    : 0x{:016X} (SizeOfImage: 0x{:08X})",
            meta.image_base, meta.size_of_image
        );
        println!("  Signed ARM64 Modules   : {}", meta.static_modules);
        println!("  AOT Dylib Functions    : {}", meta.aot_count);
        println!("  AOT Dylib              : {}", meta.aot_dylib.as_str());
        println!("  Bundled Manifest (TOML): {}", bundled_manifest.is_file());
        println!("  Bundled AotCache Dir   : {}", bundled_aot_dir.is_dir());
        println!("  Bundled Shader Helper  : {}", bundled_shaderd.is_file());
        println!("  Bundled Metal IR Conv  : {}", bundled_msc.is_file());
        println!("  Bundled DXILConv (DX11): {}", bundled_dxilconv.is_file());
        println!("  Bundled MoltenVK (VK)  : {}", bundled_moltenvk.is_file());
        println!(
            "  Shader Mode            : {}",
            if precompiled {
                "precompiled"
            } else {
                "runtime"
            }
        );
        println!("  Shader Compiler        : {shader_compiler}");
        if !shader_namespace.is_empty() {
            println!("  Shader Namespace       : {shader_namespace}");
            if !shader_profile.is_empty() {
                println!("  Shader Profile         : {shader_profile}");
            }
        }
        if direct_vulkan {
            println!("  Vulkan Package         : {vulkan_package}");
        }
        return Ok(());
    }

    let game_dir = resources_dir.join("Game");
    let target_pe = game_dir.join(meta.exe_rel.as_str());
    let loader_bin = macos_dir.join("port-runner");
    let has_bundled_game = target_pe.is_file();

    let mut aot_dylibs = Vec::new();
    let primary_aot_name: &str = meta.aot_dylib.as_str();
    if !primary_aot_name.is_empty() {
        let primary_aot = frameworks_dir.join(primary_aot_name);
        if primary_aot.is_file() {
            aot_dylibs.push(primary_aot.to_string_lossy().into_owned());
        }
    }
    for extra in &meta.extra_dylibs {
        let p = frameworks_dir.join(extra);
        if p.is_file() {
            aot_dylibs.push(p.to_string_lossy().into_owned());
        }
    }

    let dyld_fallback = match std::env::var("DYLD_FALLBACK_LIBRARY_PATH") {
        Ok(existing) if !existing.trim().is_empty() => {
            format!("{}:{existing}", frameworks_dir.display())
        }
        _ => format!(
            "{}:/opt/homebrew/lib:/usr/local/lib:/usr/lib",
            frameworks_dir.display()
        ),
    };

    let bundled_path = match std::env::var("PATH") {
        Ok(existing) if !existing.trim().is_empty() => {
            format!("{}:{existing}", macos_dir.display())
        }
        _ => format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", macos_dir.display()),
    };

    let env_unset = |key: &str| std::env::var_os(key).filter(|v| !v.is_empty()).is_none();

    let mut cmd = std::process::Command::new(&loader_bin);
    if direct_vulkan {
        if !has_bundled_game || !bundled_manifest.is_file() || loader_bin.is_symlink() {
            eprintln!("Vulkan package requires its bundled PE, manifest and runner");
            std::process::exit(1);
        }
        // Native children invoke port-runner directly. An app invocation is
        // always the primary launch, even with inherited child settings.
        cmd.env_remove("PORT_CHILD_PROCESS")
            .arg("--require-vulkan-package")
            .arg(vulkan_package);
    }
    if has_bundled_game {
        cmd.arg("--game-dir")
            .arg(&game_dir)
            .arg("--exe")
            .arg(meta.exe_rel.as_str());
    } else {
        // External game directory outside the `.app` bundle: pass `--exe` and let `port-runner`
        // resolve the user-chosen folder via persisted security-scoped bookmark or `NSOpenPanel`.
        cmd.arg("--exe").arg(meta.exe_rel.as_str());
    }
    cmd.args(&args)
        .env("PATH", &bundled_path)
        .env("DYLD_FALLBACK_LIBRARY_PATH", &dyld_fallback);

    let bundled_steam_app_id: &str = meta.steam_id.as_str();
    if !bundled_steam_app_id.is_empty()
        && bundled_steam_app_id != "0"
        && bundled_steam_app_id.chars().all(|c| c.is_ascii_digit())
    {
        cmd.env("STEAM_APPID", bundled_steam_app_id)
            .env("SteamAppId", bundled_steam_app_id)
            .env("SteamGameId", bundled_steam_app_id);
    }

    if has_bundled_game && (direct_vulkan || env_unset("PORT_GAME_DIR")) {
        cmd.env("PORT_GAME_DIR", &game_dir);
    }
    if bundled_manifest.is_file() && (precompiled || env_unset("PORT_MANIFEST")) {
        cmd.env("PORT_MANIFEST", &bundled_manifest);
    }
    cmd.envs(bundle_paths::runtime_paths(
        contents_dir,
        meta.cache_key.as_str(),
    ));
    if !aot_dylibs.is_empty() && env_unset("PORT_AOT_DYLIB") {
        cmd.env("PORT_AOT_DYLIB", aot_dylibs.join(":"));
    }
    if env_unset("PORT_REGISTRY_TSV") {
        cmd.env("PORT_REGISTRY_TSV", &bundled_registry_tsv);
    }
    if env_unset("AW2_REGISTRY_TSV") {
        cmd.env("AW2_REGISTRY_TSV", &bundled_registry_tsv);
    }
    if bundled_shaderd.is_file() {
        if env_unset("PORT_SHADERD") {
            cmd.env("PORT_SHADERD", &bundled_shaderd);
        }
        if env_unset("AW2_SHADERD") {
            cmd.env("AW2_SHADERD", &bundled_shaderd);
        }
    }
    let mut reference = false;
    if !precompiled {
        let policy = match std::env::var("PORT_SHADER_COMPILER") {
            Ok(value) => value.trim().to_owned(),
            Err(std::env::VarError::NotPresent) => match shader_compiler {
                "" if bundled_msc.is_file() => "msc",
                "" => "native",
                policy => policy,
            }.to_owned(),
            Err(e) => return Err(e.into()),
        };
        reference = matches!(policy.as_str(), "msc" | "prefer-native");
        cmd.env("PORT_SHADER_COMPILER", policy);
    }
    if !reference {
        cmd.env_remove("METAL_IRCONVERTER_DYLIB").env_remove("AW2_DXILCONV");
    } else if env_unset("METAL_IRCONVERTER_DYLIB") {
        if bundled_msc.is_file() {
            cmd.env("METAL_IRCONVERTER_DYLIB", &bundled_msc);
        } else if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            let host = std::path::PathBuf::from(home)
                .join(".local/opt/metal-shaderconverter/lib/libmetalirconverter.dylib");
            if host.is_file() {
                cmd.env("METAL_IRCONVERTER_DYLIB", host);
            }
        }
    }
    if reference && bundled_dxilconv.is_file() && env_unset("AW2_DXILCONV") {
        cmd.env("AW2_DXILCONV", &bundled_dxilconv);
    }
    if bundled_moltenvk.is_file() && env_unset("PORT_VULKAN_DYLIB") {
        cmd.env("PORT_VULKAN_DYLIB", &bundled_moltenvk);
    }
    if !shader_namespace.is_empty() {
        // The runner validates the signed inventory and pins all cache paths after
        // applying manifest knobs. Requiring the namespace also catches a lost index.
        if std::env::var_os("PORT_SHADER_COMPILER")
            .is_some_and(|v| v.to_str().map(str::trim) != Some(shader_compiler))
        {
            eprintln!("This app requires PORT_SHADER_COMPILER={shader_compiler}. Unset the override or rebuild the app.");
            std::process::exit(1);
        }
        cmd.env("PORT_REQUIRED_SHADER_NAMESPACE", shader_namespace)
            .env("PORT_SHADER_COMPILER", shader_compiler)
            .env("PORT_SHADER_BACKEND", "cache-only")
            .env("PORT_SHADER_FINGERPRINT", shader_namespace)
            .env_remove("PORT_SHADER_SELECTION");
        if !shader_profile.is_empty() {
            cmd.env("PORT_SHADER_PROFILE", shader_profile);
        }
        if !direct_vulkan {
            cmd.env_remove("PORT_SHADER_TARGET");
        }
    }
    if direct_vulkan {
        // The runner verifies the pin and fixes the store and ABI after
        // manifest processing. Do not carry host dyld search overrides into it.
        for (key, _) in std::env::vars_os() {
            if key.as_encoded_bytes().starts_with(b"DYLD_") {
                cmd.env_remove(key);
            }
        }
        cmd.env_remove("DYLD_FALLBACK_LIBRARY_PATH")
            .env("PORT_VULKAN_DYLIB", &bundled_moltenvk)
            .env("PORT_VULKAN_SHADER_MODE", "cache-only")
            .env("PORT_SHADER_BACKEND", "cache-only");
    }

    use std::os::unix::process::CommandExt;
    let err = cmd.exec();
    eprintln!("Failed to exec {}: {err}", loader_bin.display());
    std::process::exit(1);
}
