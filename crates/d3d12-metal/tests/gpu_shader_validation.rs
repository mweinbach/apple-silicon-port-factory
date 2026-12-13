//! Diagnostic builds must instrument the exact linked PSO without consuming or
//! replacing a prepared archive. Use different processes for Metal's device flags.
#![cfg(target_os = "macos")]

use d3d12_metal::metal::pipeline::apply_immutable_pipeline_options;
use dxil_metal::pso_cache::{
    run_archive_only, CacheOutcomeKind, PipelineCache, PipelineCacheConfig,
};
use objc2_foundation::NSString;
use objc2_metal::*;
use std::{env, fs, path::Path, process::Command, time::SystemTime};

fn run(phase: &str) {
    let validation = phase == "validate";
    let dev = MTLCreateSystemDefaultDevice().expect("Metal device");
    assert!(dev.supportsFamily(MTLGPUFamily::Metal4));
    let cache = PipelineCache::open(
        &dev,
        &PipelineCacheConfig {
            dir: Some(env::current_dir().unwrap()),
            max_archives: 4,
            flush_on_drop: false,
        },
    )
    .unwrap();
    // A validation run sits between two production processes using the same directory.
    // It must see neither archived keys nor the on-disk prewarm ledger.
    let warm = phase == "warm";
    const PRODUCTION: u128 = 0x17;
    const DIAGNOSTIC: u128 = 0x29;
    assert_eq!(cache.is_cold_device(), phase == "cold");
    assert_eq!(cache.has_indexed_compute_key(1), warm);
    assert_eq!(cache.has_indexed_render_key(2), warm);
    assert_eq!(cache.is_manifest_prewarmed(PRODUCTION), warm);
    assert!(!cache.is_manifest_prewarmed(DIAGNOSTIC));
    let lib = cache
        .library_from_source(
            "validation",
            r#"#include <metal_stdlib>
            using namespace metal;
            kernel void write_value(device uint *dst [[buffer(0)]]) { dst[0] = 13; }
            vertex float4 point() { return float4(0, 0, 0, 1); }
            fragment float4 color() { return float4(1, 0, 0, 1); }"#,
        )
        .unwrap();
    let function = |name: &str| {
        let f = MTL4LibraryFunctionDescriptor::new();
        f.setLibrary(Some(&lib));
        f.setName(Some(&NSString::from_str(name)));
        f
    };
    let compute = MTL4ComputePipelineDescriptor::new();
    compute.setComputeFunctionDescriptor(Some(&function("write_value")));
    apply_immutable_pipeline_options(&compute);
    let render = MTL4RenderPipelineDescriptor::new();
    render.setVertexFunctionDescriptor(Some(&function("point")));
    render.setFragmentFunctionDescriptor(Some(&function("color")));
    unsafe {
        render.setRasterSampleCount(1);
        render
            .colorAttachments()
            .objectAtIndexedSubscript(0)
            .setPixelFormat(MTLPixelFormat::RGBA8Unorm);
    }
    apply_immutable_pipeline_options(&render);
    let cs = || cache.compute_pipeline_with_meta(Some(1), &compute);
    let ps = || cache.render_pipeline_with_meta(Some(2), &render);
    let want = if validation {
        MTLShaderValidation::Enabled
    } else {
        MTLShaderValidation::Disabled
    };
    let outcome = if warm {
        CacheOutcomeKind::ArchiveHit
    } else {
        CacheOutcomeKind::Compiled
    };
    if validation {
        assert_eq!(cache.loaded_archive_count(), 0);
        // Simulate a caller overriding the validation request. Neither
        // failed result can satisfy an archive lookup or poison the retry.
        let disabled = MTL4PipelineOptions::new();
        disabled.setShaderValidation(MTLShaderValidation::Disabled);
        compute.setOptions(Some(&disabled));
        render.setOptions(Some(&disabled));
        for error in [cs().err(), ps().err()] {
            assert!(error
                .unwrap()
                .to_string()
                .contains("validation requested but disabled by descriptor"));
        }
        assert_eq!(cache.stats().compiles, 0);
        assert_eq!(cache.stats().failures, 2);
        apply_immutable_pipeline_options(&compute);
        apply_immutable_pipeline_options(&render);
        for error in [run_archive_only(cs).err(), run_archive_only(ps).err()] {
            assert!(error
                .unwrap()
                .to_string()
                .contains("archive-only cache miss"));
        }
    }
    let (c, cm) = if warm { run_archive_only(cs) } else { cs() }.unwrap();
    let (r, rm) = if warm { run_archive_only(ps) } else { ps() }.unwrap();
    assert_eq!(cm.outcome, outcome);
    assert_eq!(rm.outcome, outcome);
    // SAFETY: Both PSOs are live Metal 4 objects from this device.
    unsafe {
        assert_eq!(c.shaderValidation(), want);
        assert_eq!(r.shaderValidation(), want);
    }
    assert_eq!(cs().unwrap().1.outcome, CacheOutcomeKind::MemoryHit);
    assert_eq!(ps().unwrap().1.outcome, CacheOutcomeKind::MemoryHit);
    if validation {
        // A positive hit on this key cannot mask a contradictory descriptor.
        let disabled = MTL4PipelineOptions::new();
        disabled.setShaderValidation(MTLShaderValidation::Disabled);
        compute.setOptions(Some(&disabled));
        render.setOptions(Some(&disabled));
        let hits = cache.stats().memory_hits;
        assert!(cs().is_err());
        assert!(ps().is_err());
        assert_eq!(cache.stats().memory_hits, hits);
        assert_eq!(cache.stats().failures, 4);
    }
    assert_eq!(cache.flush().unwrap().is_some(), phase == "cold");
    if !warm {
        // The diagnostic marker may be visible in memory. Publishing it to
        // the production ledger would make the next launch skip preparation.
        let marker = if validation { DIAGNOSTIC } else { PRODUCTION };
        cache.mark_manifest_prewarmed(marker).unwrap();
        if !validation {
            assert!(cache.is_manifest_prewarmed(PRODUCTION));
        }
    }
}

#[test]
#[ignore = "requires a physical Metal 4 device and both Metal validation layers"]
fn immutable_compute_and_render_validation() {
    if let Ok(phase) = env::var("D3D12_VALIDATION_CASE") {
        assert!(matches!(phase.as_str(), "cold" | "validate" | "warm"));
        run(&phase);
        return;
    }
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("validation-{stamp}"));
    fs::create_dir(&dir).unwrap();
    for phase in ["cold", "validate", "warm"] {
        let output = Command::new(env::current_exe().unwrap())
            .current_dir(&dir)
            .args([
                "--ignored",
                "--exact",
                "immutable_compute_and_render_validation",
                "--nocapture",
            ])
            .env("D3D12_VALIDATION_CASE", phase)
            .env("MTL_DEBUG_LAYER", "1")
            .env(
                "MTL_SHADER_VALIDATION",
                if phase == "validate" { "1" } else { "0" },
            )
            .env("MTL_SHADER_VALIDATION_ABORT_ON_FAULT", "1")
            .env("MTL_SHADER_VALIDATION_REPORT_TO_STDERR", "1")
            .output()
            .unwrap();
        let log = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "{phase} {:?}\n{log}",
            output.status
        );
        assert!(!log.contains("Invalid Metal usage"), "{phase}\n{log}");
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
    }
    fs::remove_dir_all(dir).unwrap();
}
