//! Validate the packaged Windows entry path and the bridge before executing
//! guest code. A child may select a different PE but inherits the same store.

use super::{builtin_override_spec, route_authorizes_native_module, Args};
use anyhow::{ensure, Context, Result};
use dxil_metal::{precompiled, vulkan_bundle::Package};
use port_manifest::GameManifest;
use std::{
    env,
    path::{Path, PathBuf},
};

/// Darwin can return the invocation symlink from current_exe. Check both
/// locations so a link to the runner outside Contents/MacOS cannot select
/// ordinary development mode. Preserve other profiles' existing discovery.
pub(super) fn activate(
    pin: Option<&str>,
    manifest: Option<&Path>,
    primary: Option<&str>,
) -> Result<PathBuf> {
    use dxil_metal::vulkan_bundle;
    let activate = |exe: &Path| {
        vulkan_bundle::activate_for_executable(exe, pin, manifest, primary)
            .map_err(|e| anyhow::anyhow!("Vulkan package: {e}"))
    };
    let exe = env::current_exe()?;
    let resolved = exe.canonicalize()?;
    activate(&exe)?;
    if resolved != exe && vulkan_bundle::active().is_none() {
        activate(&resolved)?;
    }
    Ok(if vulkan_bundle::active().is_some() {
        resolved
    } else {
        exe
    })
}

fn check_routes(manifest: &GameManifest, overrides: Option<&str>) -> Result<()> {
    let routing = manifest.routing_table(&[], overrides);
    ensure!(
        !routing.disable_all_builtin_overrides()
            && !manifest
                .native_modules
                .keys()
                .any(|name| win32_rt::canonical_dll(name) == "vulkan_1.dll"),
        "Vulkan package requires the builtin Vulkan bridge"
    );
    for name in ["vulkan-1.dll", "vulkan_1.dll"] {
        ensure!(
            !routing.routes().contains_key(name) || route_authorizes_native_module(&routing, name),
            "Vulkan package forbids redirecting {name}"
        );
    }
    Ok(())
}

pub(super) fn check(
    args: &Args,
    manifest: Option<&GameManifest>,
    exe: &Path,
    child: bool,
    package: &Package,
) -> Result<bool> {
    let manifest = manifest.context("missing packaged game.toml")?;
    check_routes(manifest, builtin_override_spec(args).as_deref())?;
    let contents = exe
        .parent()
        .and_then(Path::parent)
        .context("missing Contents")?
        .canonicalize()?;
    win32_rt::path::protect_native_subtree(&contents.join(dxil_metal::vulkan_bundle::ROOT));
    win32_rt::path::protect_native_subtree(&contents.join("Resources/ShaderCache"));
    win32_rt::path::protect_native_file(&package.primary);
    if !child {
        let game = contents.join("Resources/Game");
        let requested = args
            .pe_path
            .clone()
            .unwrap_or_else(|| args.game_dir.join(&args.exe));
        ensure!(
            args.game_dir.canonicalize()? == game && requested.canonicalize()? == package.primary,
            "Vulkan package requires its bundled game directory and primary PE"
        );
        // A direct runner launch can inherit a relative AotCache from the
        // packaged manifest. Keep those prewarmed blocks read-only too.
        let bundled = contents.join("Resources/AotCache");
        let mut writable = env::var_os("PORT_AOT_DIR")
            .or_else(|| env::var_os("AW2_DLL_AOT_DIR"))
            .filter(|v| !v.is_empty())
            .map(PathBuf::from);
        if args.aot_dir.is_none()
            && writable
                .as_ref()
                .is_some_and(|p| p.canonicalize().ok().as_ref() == Some(&bundled))
        {
            writable = None;
        }
        let writable = writable.unwrap_or_else(|| {
            env::var_os("HOME")
                .filter(|h| !h.is_empty())
                .map(|h| PathBuf::from(h).join("Library/Caches"))
                .unwrap_or_else(env::temp_dir)
                .join("port-factory/aot")
        });
        precompiled::ensure_outside_bundle(&contents, &writable)?;
        env::set_var("PORT_AOT_DIR", &writable);
        env::set_var("AW2_DLL_AOT_DIR", &writable);
        env::set_var("PORT_AOT_FALLBACK_DIR", bundled);
    }
    ensure!(
        package.has_direct3d == precompiled::active().is_some()
            && precompiled::active().is_none_or(|b| b.moltenvk),
        "Vulkan package disagrees with the Direct3D inventory"
    );
    ensure!(
        package.has_direct3d || (!args.prewarm_shaders && !args.verify_pso_cache),
        "Vulkan-only app has no Direct3D pipeline inventory"
    );
    ensure!(
        args.pso_manifest_dirs.is_empty(),
        "a packaged app cannot redirect the pipeline manifest"
    );
    let sealed = win32_rt::misc::vulkan_1::verify_packaged_driver().map_err(anyhow::Error::msg)?;
    // Startup precedes logger installation. Report the checked image even
    // on a direct runner launch. Keep machine-readable stdout separate.
    eprintln!(
        "PORT_VK_PACKAGE active package={} mode=cache-only sealed_utilities_v1={sealed} driver={}",
        package.id,
        package.driver.display()
    );
    Ok(sealed)
}

pub(super) fn verify_libraries(
    package: &Package,
    sealed_utilities: bool,
    json: bool,
) -> Result<()> {
    let device = package.verify_libraries()?;
    if json {
        #[cfg(feature = "cli")]
        {
            use port_factory::json_output::{JsonEnvelope, JsonObj};
            let groups = &package.store.inventory().groups;
            let stages = groups.values().map(|g| g.stages.len() as u64).sum();
            let [major, minor, patch] = package.abi.version;
            let data = JsonObj::new()
                .str("package", package.id.clone())
                .str("inventory", package.store.id().to_owned())
                .str("target", package.store.inventory().target.clone())
                .u64("groups", groups.len() as u64)
                .u64("stages", stages)
                .str("moltenvk_version", format!("{major}.{minor}.{patch}"))
                .u64("metadata_version", package.abi.metadata_version.into())
                .bool("flip_y", package.abi.flip_y)
                .bool("argument_buffers", package.abi.argument_buffers)
                .bool("has_direct3d", package.has_direct3d)
                .str("renderer_sha256", package.renderer_hash.clone())
                .str("driver_sha256", package.driver_hash.clone())
                .str("pe_sha256", package.primary_hash.clone())
                .bool("sealed_utilities_v1", sealed_utilities)
                .str("device", device)
                .build();
            super::run_limits::write_json_stdout(
                &JsonEnvelope::ok("verify-vulkan-package", data).to_json_pretty(),
            );
            return Ok(());
        }
        #[cfg(not(feature = "cli"))]
        anyhow::bail!("--json requires the CLI build");
    }
    println!(
        "PORT_VK_PACKAGE verified {} device={device} sealed_utilities_v1={sealed_utilities}",
        package.description()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn packaged_vulkan_declines_other_dll_routes() {
        let manifest = GameManifest::default();
        check_routes(&manifest, None).unwrap();
        check_routes(&manifest, Some("vulkan-1.dll")).unwrap();
        for spec in [
            "0",
            "-vulkan-1.dll",
            "vulkan-1.dll=guest-only",
            "vulkan_1.dll=disabled",
            "vulkan-1.dll=builtin:other.dll",
            "vulkan_1.dll=alias:other.dll",
        ] {
            assert!(check_routes(&manifest, Some(spec)).is_err(), "{spec}");
        }
    }
}
