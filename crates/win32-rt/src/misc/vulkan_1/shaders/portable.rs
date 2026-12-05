//! The bridge still owns driver admission, temporary modules and the single
//! original Vulkan batch. Both modes use its complete, handle-free request.

use dxil_metal::{
    spirv_metal::ApplePlatform,
    vulkan_shader::{compile_program, DirectStage, Failure, ProgramRequest},
    vulkan_store::{self, Store},
};
use std::{path::PathBuf, sync::OnceLock};

fn failed(error: impl std::fmt::Display) -> Failure {
    Failure::Compiler(format!("Vulkan store: {error}"))
}

fn root() -> Result<&'static PathBuf, Failure> {
    static ROOT: OnceLock<Result<PathBuf, Failure>> = OnceLock::new();
    ROOT.get_or_init(|| {
        let dir = std::env::var_os("PORT_VULKAN_SHADER_STORE")
            .filter(|s| !s.is_empty())
            .ok_or_else(|| failed("set PORT_VULKAN_SHADER_STORE to a directory"))?;
        std::path::absolute(dir).map_err(failed)
    })
    .as_ref()
    .map_err(Clone::clone)
}

pub(super) fn check_target(store: &Store) -> Result<(), Failure> {
    let platform = if cfg!(all(target_os = "ios", target_abi = "sim")) {
        ApplePlatform::IosSimulator
    } else if cfg!(all(target_os = "ios", not(target_abi = "macabi"))) {
        ApplePlatform::Ios
    } else if cfg!(target_os = "macos") {
        ApplePlatform::MacOS
    } else {
        return Err(failed("unsupported Vulkan playback platform"));
    };
    let os = objc2_foundation::NSProcessInfo::processInfo().operatingSystemVersion();
    let target = store.target();
    let (major, minor) = target.min_os;
    if target.platform != platform
        || (major as isize, minor as isize) > (os.majorVersion, os.minorVersion)
    {
        return Err(failed(format!(
            "{} cannot run on {platform:?} {}.{}",
            store.inventory().target,
            os.majorVersion,
            os.minorVersion
        )));
    }
    if std::env::var_os("PORT_SHADER_TARGET").is_some() {
        store
            .require_target(dxil_metal::native::native_target().map_err(failed)?)
            .map_err(failed)?;
    }
    Ok(())
}

pub(super) fn player() -> Result<&'static Store, Failure> {
    if let Some(package) = dxil_metal::vulkan_bundle::active() {
        // Startup verifies the deployment before any guest call. The package
        // owns the immutable Store for the entire lifetime of the process.
        return Ok(&package.store);
    }
    static STORE: OnceLock<Result<Store, Failure>> = OnceLock::new();
    STORE
        .get_or_init(|| {
            let store = Store::open(root()?).map_err(failed)?;
            check_target(&store)?;
            Ok(store)
        })
        .as_ref()
        .map_err(Clone::clone)
}

pub(super) fn prepare(request: &ProgramRequest, replay: bool) -> Result<Vec<DirectStage>, Failure> {
    if replay {
        return player()?.load(request).map_err(failed);
    }
    let key = vulkan_store::record_request(root()?, request).map_err(failed)?;
    log::info!(target: "vulkan", "PORT_VK_STORE captured group={key}");
    compile_program(request)
}

/// Called only for VK_SUCCESS with every pipeline handle non-null. A write
/// error leaves an unlinked capture and must never invalidate guest handles.
pub(super) fn linked(requests: &[&ProgramRequest], replay: bool) -> Result<(), Failure> {
    if replay {
        let report = player()?.link_report(requests).map_err(failed)?;
        log::info!(target: "vulkan", "{report}");
    } else {
        vulkan_store::record_linked(root()?, requests).map_err(failed)?;
        log::info!(target: "vulkan", "PORT_VK_STORE source_linked count={}", requests.len());
    }
    Ok(())
}
