//! Self-checking Windows x64 guests using the SDK COM vtables. The native
//! path is opt-in even here. See docs/SM13.md for isolated, serial commands.
#![cfg(all(target_os = "macos", target_arch = "aarch64"))]

mod guest_corpus_common;

#[path = "sm13_guests/external.rs"]
mod external;
use guest_corpus_common::*;
use std::{fs, time::Duration};

fn guest(name: &str, source: &str, d3d9: bool, markers: &[&str]) {
    let zig = find_zig().expect("install Zig or set ZIG");
    let temp = TempDir::new(name);
    let dir = temp.path();
    fs::write(dir.join("check.h"), include_str!("sm13_guests/check.h")).unwrap();
    let libs: &[&str] = if d3d9 {
        fs::write(dir.join("device9.h"), include_str!("sm13_guests/device9.h")).unwrap();
        &["d3d9", "kernel32"]
    } else {
        &["kernel32"]
    };
    let exe = compile_c_guest(&zig, dir, name, source, libs);
    let mode = ExecMode::LiveJit;
    let result = run_guest(dir, &exe, &dir.join("aot"), mode, Duration::from_secs(90));
    let mut markers = markers.to_vec();
    markers.push("Stub Registry Summary: 0 stubs hit");
    assert_clean_run(name, mode, &result, &markers);
    for line in result.log.lines().filter(|line| {
        line.contains("Validation Enabled")
            || line.contains("Metal device:")
            || line.contains("D3DERR_INVALIDCALL")
            || markers.iter().any(|marker| line.contains(marker))
    }) {
        eprintln!("{line}");
    }
}

fn require_native() {
    assert_eq!(
        dxil_metal::CompilerPolicy::from_env().unwrap(),
        dxil_metal::CompilerPolicy::Native,
        "run with PORT_SHADER_COMPILER=native"
    );
}

#[test]
#[ignore = "requires Zig and a Metal device. Use an empty cache for the native cache-only miss"]
fn device_policy() {
    let native = dxil_metal::CompilerPolicy::from_env().unwrap() == dxil_metal::CompilerPolicy::Native;
    let sealed = dxil_metal::BackendKind::from_env() == Some(dxil_metal::BackendKind::CacheOnly);
    let src = format!(
        "#define EXPECT_NATIVE {}\n#define EXPECT_SEALED {}\n{}",
        u8::from(native),
        u8::from(sealed),
        include_str!("sm13_guests/policy.c")
    );
    let mut markers = vec!["SM13 POLICY PASS"];
    if native && sealed {
        markers.push("cache-only");
    }
    guest("sm13_policy", &src, true, &markers);
}

#[test]
#[ignore = "requires Zig, native compilation and a physical Metal 4 GPU"]
fn native_d3d8() {
    require_native();
    guest(
        "sm13_8",
        include_str!("sm13_guests/d3d8.c"),
        false,
        &[
            "SM13 D3D8 PASS",
            "SM13 D3D8 clipped clears and masked redraw verified",
            "needs a live programmable pixel shader",
        ],
    );
}

#[test]
#[ignore = "requires Zig, native compilation and a physical Metal 4 GPU"]
fn native_d3d9() {
    require_native();
    guest(
        "sm13_9",
        include_str!("sm13_guests/d3d9.c"),
        true,
        &[
            "SM13 D3D9 PASS",
            "SM13 D3D9 clipped clears and additive redraw verified",
            "render target is also a sampled texture",
            "outside declared minimum",
            "stream 0 instancing",
            "cannot mix SM3",
            "D3DRS_ZENABLE",
        ],
    );
}

#[test]
#[ignore = "requires PORT_SM13_SDL_SOURCE, Zig, native compilation and a physical Metal 4 GPU"]
fn external_sdl2_yuv() {
    require_native();
    guest("sm13_yuv", &external::sdl(), true, &["SM13 YUV PASS"]);
}

#[test]
#[ignore = "requires PORT_SM13_ANGLE_DIR, Zig, native compilation and a physical Metal 4 GPU"]
fn external_angle_blits() {
    require_native();
    guest("sm13_blit", &external::angle(), true, &["SM13 BLIT PASS"]);
}
