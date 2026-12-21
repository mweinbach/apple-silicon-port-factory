//! Cold-device Metal 4 shader & PSO prewarm orchestration with native macOS progress UI.

use win32_rt as w;

#[cfg(all(feature = "cli", target_os = "macos"))]
mod loose;
#[cfg(all(feature = "cli", target_os = "macos"))]
pub(crate) use loose::select as select_loose_utilities;

#[cfg(feature = "cli")]
fn msl_budget(value: &std::ffi::OsStr) -> anyhow::Result<u32> {
    value
        .to_str()
        .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|&n| n <= 1024)
        .ok_or_else(|| anyhow::anyhow!("PORT_PREWARM_MSL_CACHE_MIB needs an integer from 0 to 1024"))
}

/// Only explicit offline builds can enable this index. A sealed player, archive
/// repair or verify-only process must not discover tools to initialize it.
#[cfg(feature = "cli")]
pub(crate) fn start_msl_reuse(
    prewarm: bool,
) -> anyhow::Result<Option<&'static dxil_metal::ShaderPipeline>> {
    use dxil_metal::ShaderPipeline;
    if !prewarm || dxil_metal::precompiled::active().is_some() {
        return Ok(None);
    }
    let Some(value) = std::env::var_os("PORT_PREWARM_MSL_CACHE_MIB") else {
        return Ok(None);
    };
    let mib = msl_budget(&value)?;
    if mib == 0 || ShaderPipeline::requires_precompiled() {
        return Ok(None);
    }
    let pipeline = ShaderPipeline::global()?;
    pipeline.enable_msl_reuse(mib)?;
    Ok(Some(pipeline))
}

#[cfg(all(test, feature = "cli"))]
#[test]
fn msl_budget_is_explicit_and_bounded() {
    for (text, n) in [("0", 0), ("1", 1), ("1024", 1024)] {
        assert_eq!(msl_budget(text.as_ref()).unwrap(), n);
    }
    for text in ["", "-1", "+2", "1.5", " 4", "1025", "4294967296"] {
        assert!(msl_budget(text.as_ref()).is_err());
    }
    assert!(start_msl_reuse(false).unwrap().is_none());
}

#[cfg(feature = "cli")]
pub(crate) fn combined_utility_source() -> String {
    let mut src = d3d12_metal::metal::clear::bundled_source();
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        src.push('\n');
        src.push_str(vulkan_metal::BLIT_MSL);
    }
    src
}

/// Include the runtime's own clear, fill, upscale and presentation kernels when
/// baking a portable library or native archive. Verification uses the dispatch descriptors
/// with compiler fallback disabled, even for the variants first used during play.
#[cfg(feature = "cli")]
pub(crate) fn prepare_bundled_utilities(archive_only: bool) -> anyhow::Result<usize> {
    use d3d12_metal::metal::clear;
    use dxil_metal::pso_cache;

    if !archive_only && dxil_metal::precompiled::active().is_none() {
        if let Some(root) = std::env::var_os("PORT_PRECOMPILED_EXPORT_REFLECTION") {
            port_factory::steam_library::export_legacy_inputs(std::path::Path::new(&root))?;
        }
        let export = pso_cache::export_dir().map(ToOwned::to_owned).or_else(|| {
            std::env::var_os("PORT_METAL_UTILITY_EXPORT")
                .filter(|s| !s.is_empty())
                .map(std::path::PathBuf::from)
        });
        if let Some(dir) = export {
            let is_macos_target = dxil_metal::native::configured_target()
                .ok()
                .flatten()
                .is_none_or(|t| t.platform == dxil_metal::spirv_metal::ApplePlatform::MacOS);
            if is_macos_target {
                let _ = d3d12_metal::metal::device();
            }
            port_factory::steam_library::compile_utility_library(
                &dir,
                &combined_utility_source(),
                pso_cache::rtz_fp_conversion_enabled(),
            )?;
        }
    }
    if pso_cache::utility_library_path().is_none() {
        return Ok(0);
    }
    let result = if archive_only {
        pso_cache::run_archive_only(clear::prewarm_compute_variants)
    } else {
        clear::prewarm_compute_variants()
    };
    result.map_err(|e| anyhow::anyhow!("preparing bundled Metal utility pipelines: {e}"))
}

/// On first launch on a new Mac or after a macOS update (0 cached MTL4Archives for this
/// GPU+OS build), compile any recorded shader/PSO manifests in parallel before starting
/// the Windows entry point — showing a native macOS progress window in GUI launches so
/// double-clicked `.app` bundles never look frozen during first-time shader compilation.
pub(crate) fn run_cold_device_prewarm() -> anyhow::Result<()> {
    let mode = std::env::var("PORT_PREWARM_SHADERS").unwrap_or_default();
    let lower = mode.trim().to_ascii_lowercase();
    if lower == "0" || lower == "off" {
        d3d12_metal::metal::pso_manifest::hydrate_warm_cache_background();
        return Ok(());
    }
    let only_if_cold = !(lower == "1" || lower == "force");
    let Some(device_id) = d3d12_metal::metal::pso_manifest::prewarm_needed(only_if_cold) else {
        d3d12_metal::metal::pso_manifest::hydrate_warm_cache_background();
        return Ok(());
    };
    w::hitch::heartbeat_stage(w::hitch::HeartbeatKind::LoaderMap, "shader_prewarm");
    let res = if w::macos::active() {
        let app_name = w::config::app_config().app_name;
        w::macos::progress_window_open(
            format!("{app_name} — Preparing Shaders"),
            format!("Compiling Metal 4 shaders for {device_id}..."),
            0,
        );
        let done_flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done_flag_bg = done_flag.clone();
        let last_tick = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let bg = std::thread::spawn(move || {
            let r = d3d12_metal::metal::pso_manifest::prewarm_for_current_device_with_progress(
                None,
                only_if_cold,
                |p| {
                    w::hitch::heartbeat(w::hitch::HeartbeatKind::LoaderMap);
                    let prev = last_tick.load(std::sync::atomic::Ordering::Relaxed);
                    if p.done == 0
                        || p.done >= p.total
                        || p.done.saturating_sub(prev) >= 4
                        || p.total <= 32
                    {
                        last_tick.store(p.done, std::sync::atomic::Ordering::Relaxed);
                        w::macos::progress_window_update(
                            format!(
                                "{}: {} / {} ({})",
                                p.stage, p.done, p.total, p.device_identity
                            ),
                            p.done,
                            p.total,
                        );
                    }
                },
            );
            done_flag_bg.store(true, std::sync::atomic::Ordering::Release);
            r
        });
        let _ = w::macos::run_main_loop(&|| {
            done_flag.load(std::sync::atomic::Ordering::Acquire).then_some(0)
        });
        w::macos::progress_window_close();
        bg.join().unwrap_or_else(|_| Err("shader prewarm thread panicked".into()))
    } else {
        d3d12_metal::metal::pso_manifest::prewarm_for_current_device_with_progress(
            None,
            only_if_cold,
            |_| {
                w::hitch::heartbeat(w::hitch::HeartbeatKind::LoaderMap);
            },
        )
    };
    w::hitch::heartbeat_stage(w::hitch::HeartbeatKind::LoaderMap, "shader_prewarm_done");
    if dxil_metal::precompiled::active().is_some() {
        let rep = res
            .as_ref()
            .map_err(|e| anyhow::anyhow!("precompiled pipeline prewarm failed: {e}"))?;
        if rep.tier1_failed != 0 || rep.pso_failed != 0 {
            anyhow::bail!(
                "precompiled pipeline prewarm failed for {} shaders and {} pipelines",
                rep.tier1_failed,
                rep.pso_failed
            );
        }
    }
    match res {
        Ok(rep) if !rep.skipped_warm && (rep.tier1_total > 0 || rep.pso_total > 0) => {
            log::info!(
                "cold-device shader prewarm for {}: tier1 {}/{}, pso {}/{} (skipped={}, new={}) in {} ms",
                rep.device_identity,
                rep.tier1_compiled,
                rep.tier1_total,
                rep.pso_compiled,
                rep.pso_total,
                rep.pso_indexed_skips,
                rep.pso_new_compiles,
                rep.elapsed_ms
            );
            // Selective repair on an already populated device skips already-indexed recipes;
            // still hydrate the remaining warm archive binaries into memory in the background.
            if !rep.was_cold_device {
                d3d12_metal::metal::pso_manifest::hydrate_warm_cache_background();
            }
        }
        Ok(_) => {
            d3d12_metal::metal::pso_manifest::hydrate_warm_cache_background();
        }
        Err(e) => {
            log::warn!("cold-device shader prewarm skipped: {e}");
            d3d12_metal::metal::pso_manifest::hydrate_warm_cache_background();
        }
    }
    Ok(())
}
