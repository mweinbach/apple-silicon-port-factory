//! Self-checking Windows x64 guests using the SDK COM vtables. The native
//! path is opt-in even here. See docs/SM13.md for isolated, serial commands.
#![cfg(all(target_os = "macos", target_arch = "aarch64"))]

mod guest_corpus_common;

use dxil_metal::native_sm13 as sm;
use guest_corpus_common::*;
use std::{fmt::Write, fs, path::PathBuf, process::Command, time::Duration};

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
        std::env::var("PORT_SHADER_COMPILER").as_deref(),
        Ok("native"),
        "run with PORT_SHADER_COMPILER=native"
    );
}

#[test]
#[ignore = "requires Zig and a Metal device. Use an empty cache for the native cache-only miss"]
fn device_policy() {
    let native = std::env::var("PORT_SHADER_COMPILER")
        .is_ok_and(|s| s.trim().eq_ignore_ascii_case("native"));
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
        &["SM13 D3D8 PASS", "needs a live programmable pixel shader"],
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
            "render target is also a sampled texture",
            "outside declared minimum",
            "stream 0 instancing",
            "cannot mix SM3",
            "D3DRS_ZENABLE",
        ],
    );
}

// Exercise the offline contract on the very same bytes the guest will pass
// through Create*Shader. The live Metal path compiles its own in-memory library.
fn check_metallib(name: &str, stage: &sm::Translation) {
    let temp = TempDir::new("sm13_library");
    fs::write(temp.path().join("stage.metal"), &stage.msl).unwrap();
    let compile = [
        "metal",
        "-std=metal4.0",
        "-fno-fast-math",
        "-c",
        "stage.metal",
        "-o",
        "stage.air",
    ];
    let link = ["metallib", "stage.air", "-o", "stage.metallib"];
    for args in [&compile[..], &link[..]] {
        let out = Command::new("xcrun")
            .current_dir(temp.path())
            .args(["-sdk", "macosx"])
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{name} {args:?} failed\n{}\n{}",
            String::from_utf8_lossy(&out.stderr),
            stage.msl,
        );
    }
    assert!(fs::read(temp.path().join("stage.metallib"))
        .unwrap()
        .starts_with(b"MTLB"));
}

// Copy numeric literals only. Never compile the supplied source as C.
fn append_words(source: &mut String, name: &str, words: &[u32]) -> sm::Translation {
    let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).collect();
    let reference = sm::translate_with_options(&bytes, false).unwrap();
    let t = sm::translate_words(words).unwrap();
    check_metallib(name, &reference);
    check_metallib(name, &t);
    eprintln!(
        "{name} {} has {} words, {} instructions and {} eliminated",
        t.version,
        words.len(),
        t.instructions,
        t.eliminated.len()
    );
    write!(source, "static const DWORD {name}[] = {{").unwrap();
    for w in words {
        write!(source, "0x{w:08x},").unwrap();
    }
    source.push_str("};\n");
    t
}

#[test]
#[ignore = "requires PORT_SM13_SDL_SOURCE, Zig, native compilation and a physical Metal 4 GPU"]
fn external_sdl2_yuv() {
    require_native();
    let file = std::env::var_os("PORT_SM13_SDL_SOURCE").expect("path to SDL2 SDL_shaders_d3d.c");
    let source = fs::read_to_string(file).unwrap();
    // Import only DWORD literals from a caller-supplied copy. The fixture
    // executes the original FXC token streams, including their CTAB comments.
    let mut guest_source = String::from("#include \"device9.h\"\n");
    for (i, name) in ["JPEG", "BT601", "BT709"].iter().enumerate() {
        let tag = format!("D3D9_PixelShader_YUV_{name}[] = {{");
        let data = source
            .split_once(&tag)
            .expect("missing shader array")
            .1
            .split_once('}')
            .unwrap()
            .0;
        let words: Vec<u32> = data
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| u32::from_str_radix(s.strip_prefix("0x").expect("hex DWORD"), 16).unwrap())
            .collect();
        let t = append_words(&mut guest_source, &format!("ps{i}"), &words);
        assert_eq!(t.version.to_string(), "ps_2_0");
        assert_eq!(t.bindings.samplers.len(), 3);
    }
    guest_source.push_str(include_str!("sm13_guests/yuv.c"));
    guest("sm13_yuv", &guest_source, true, &["SM13 YUV PASS"]);
}

#[test]
#[ignore = "requires PORT_SM13_ANGLE_DIR, Zig, native compilation and a physical Metal 4 GPU"]
fn external_angle_blits() {
    require_native();
    let dir = PathBuf::from(
        std::env::var_os("PORT_SM13_ANGLE_DIR").expect("ANGLE compiled blit headers"),
    );
    let mut source = String::from("#include \"device9.h\"\n");
    let mut add = |name: &str| {
        let file = fs::read_to_string(dir.join(format!("{name}.h"))).unwrap();
        let data = file
            .split_once("[] = {")
            .expect("BYTE array")
            .1
            .split_once('}')
            .unwrap()
            .0;
        let bytes: Vec<u8> = data
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.parse().expect("decimal BYTE"))
            .collect();
        assert!(bytes.len().is_multiple_of(4));
        let words: Vec<_> = bytes
            .chunks_exact(4)
            .map(|w| u32::from_le_bytes(w.try_into().unwrap()))
            .collect();
        append_words(&mut source, name, &words)
    };
    let vs = add("standardvs");
    assert_eq!(vs.version.to_string(), "vs_2_0");
    for name in [
        "passthroughps",
        "componentmaskps",
        "componentmaskpremultps",
        "componentmaskunmultps",
        "luminanceps",
        "luminancepremultps",
        "luminanceunmultps",
    ] {
        let ps = add(name);
        assert_eq!(ps.version.to_string(), "ps_2_0");
        assert_eq!(ps.bindings.samplers.len(), 1);
        sm::validate_link(&vs, &ps).unwrap();
    }
    source.push_str(include_str!("sm13_guests/blit.c"));
    guest("sm13_blit", &source, true, &["SM13 BLIT PASS"]);
}
