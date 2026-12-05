//! Headless end-to-end Direct3D 12 Windows x86-64 guest test compiled with
//! `zig cc -target x86_64-windows-gnu` and executed through `port-runner` on
//! Apple Silicon (D3D12 COM -> `d3d12-metal` -> Metal 4).
//! Set `PORT_SHADER_COMPILER=native` to require the direct DXBC path.
//! The signed example in `scripts/build_d3d12_example.sh` uses the same guest.
//!
//! Runs the guest twice: once on the live ARM64 JIT (`PORT_AOT=0`) and once
//! from a prewarmed `.aot` block cache (`--prewarm-aot` + `PORT_AOT=1`).
//!
//! Verifies:
//! - `D3D12CreateDevice`, `CreateCommandQueue`, `CreateCommandAllocator`,
//!   `CreateCommandList`, `CreateFence` + event completion wait
//! - `D3D12SerializeRootSignature` + `CreateRootSignature` (graphics + compute)
//! - `CreateGraphicsPipelineState` (SM 5.0 DXBC VS+PS) + triangle draw over
//!   clear color + `GetCopyableFootprints` + `CopyTextureRegion` readback +
//!   exact RGBA8 pixel verification
//! - `CreateComputePipelineState` (SM 5.0 DXBC CS) + shader-visible UAV
//!   descriptor table + `Dispatch(1, 1, 1)` + UAV barrier + `CopyResource`
//!   readback + exact 64x `float4` verification
#![cfg(all(target_os = "macos", target_arch = "aarch64"))]

mod guest_corpus_common;

use dxil_metal::CompilerPolicy;

use guest_corpus_common::{
    compile_c_guest, find_zig, has_dxilconv, has_metal_irconverter, run_guest_both_modes, TempDir,
};
use std::path::PathBuf;
use std::time::Duration;

fn check_prerequisites() -> Option<PathBuf> {
    // The child inherits the selected policy. A native run can execute
    // on a build Mac with neither reference converter installed.
    if CompilerPolicy::from_env().expect("shader compiler policy") == CompilerPolicy::Native {
        return Some(find_zig().expect("native D3D12 guest needs Zig (install it or set ZIG)"));
    }
    let Some(zig) = find_zig() else {
        eprintln!("skipping d3d12_e2e: zig not found");
        return None;
    };
    if !has_dxilconv() {
        eprintln!("skipping d3d12_e2e: libdxilconv.dylib not found");
        return None;
    }
    if !has_metal_irconverter() {
        eprintln!("skipping d3d12_e2e: libmetalirconverter.dylib not found");
        return None;
    }
    Some(zig)
}

#[test]
fn d3d12_e2e_triangle_and_compute_readback() {
    let Some(zig) = check_prerequisites() else {
        return;
    };
    let tmp = TempDir::new("d3d12-e2e");
    let exe = compile_c_guest(
        &zig,
        tmp.path(),
        "d3d12_e2e_guest",
        D3D12_GUEST_C,
        &["d3d12", "kernel32"],
    );
    run_guest_both_modes(
        "d3d12_e2e",
        &exe,
        tmp.path(),
        &[
            "D3D12_E2E: device+queue+fence created",
            "D3D12_E2E: graphics+compute PSOs created",
            "D3D12_E2E: fence signaled value=1",
            "D3D12_E2E: pixels corner=(0,64,255,255) center=(0,255,0,255) far=(0,64,255,255)",
            "D3D12_E2E: compute dispatch verified (64/64 float4 exact match)",
            "D3D12_E2E: PASS ALL",
        ],
        Duration::from_secs(60),
    );
}

const D3D12_GUEST_C: &str = include_str!("d3d12/triangle_compute.c");
