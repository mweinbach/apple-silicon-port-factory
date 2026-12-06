//! Supply SDL 2.32.10's src/render/direct3d11/SDL_shaders_d3d11.c via
//! PORT_D3D11_SDL_SOURCE. The original SHA-256 is
//! 5912f013470d911beda554d4aa0742e1d87b28f7a74240e85fad51230e3a6bef.
//! Only the numeric words enter the new guest. Both original level_9_1
//! and level_9_3 containers retain their input signatures and Aon9 chunks.
use super::{check_prerequisites, compile_c_source, run_guest, shader_playback, TempDir};
use std::{fmt::Write, fs};

const NAMES: [&str; 12] = [
    "VertexShader",
    "PixelShader_Colors",
    "PixelShader_Textures",
    "PixelShader_YUV_JPEG",
    "PixelShader_YUV_BT601",
    "PixelShader_YUV_BT709",
    "PixelShader_NV12_JPEG",
    "PixelShader_NV12_BT601",
    "PixelShader_NV12_BT709",
    "PixelShader_NV21_JPEG",
    "PixelShader_NV21_BT601",
    "PixelShader_NV21_BT709",
];

fn guest_source() -> String {
    let file = std::env::var_os("PORT_D3D11_SDL_SOURCE").expect("path to SDL_shaders_d3d11.c");
    let source = fs::read_to_string(file).unwrap();
    let mut out = String::new();
    for (index, name) in NAMES.iter().enumerate() {
        let tag = format!("static const DWORD D3D11_{name}[] = {{");
        let bodies: Vec<_> = source.split(&tag).skip(1).collect();
        assert_eq!(bodies.len(), 2, "{name}: expected two FXC profiles");
        for (profile, body) in bodies.into_iter().enumerate() {
            let words: Vec<_> = body
                .split_once('}')
                .unwrap()
                .0
                .split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| u32::from_str_radix(s.strip_prefix("0x").unwrap(), 16).unwrap())
                .collect();
            assert_eq!(words.first(), Some(&u32::from_le_bytes(*b"DXBC")));
            assert_eq!(words.get(6).copied(), Some(words.len() as u32 * 4));
            write!(out, "static const unsigned s{profile}_{index}[] = {{").unwrap();
            for word in words {
                write!(out, "0x{word:08x},").unwrap();
            }
            out.push_str("};\n");
        }
    }
    out.push_str("struct blob { const unsigned *data; unsigned size; };\n");
    out.push_str("static const struct blob shaders[2][12] = {\n");
    for profile in 0..2 {
        out.push('{');
        for index in 0..NAMES.len() {
            write!(out, "{{s{profile}_{index}, sizeof(s{profile}_{index})}},").unwrap();
        }
        out.push_str("},\n");
    }
    out.push_str("};\n");
    out.push_str(include_str!("sdl.c"));
    out
}

fn exercise(prepared: bool) {
    let zig = check_prerequisites().expect("D3D11 guest prerequisites");
    let tmp = TempDir::new("sdl11");
    let exe = compile_c_source(&zig, tmp.path(), "sdl", &guest_source());
    let mut expected = vec!["ps"; 22];
    expected.extend(["vs", "vs"]);
    let report = run_guest(tmp.path(), &exe, true, &expected, |log, _| {
        assert!(
            log.contains("D3D11_SDL: verified 1408 exact pixels for 22 original FXC pairs"),
            "{log}"
        );
    });
    if prepared {
        shader_playback::verify_playback(&report, 24, 22);
    }
}

#[test]
#[ignore = "requires PORT_D3D11_SDL_SOURCE, Zig and a physical Metal 4 GPU"]
fn external_sdl2_readback() {
    exercise(false);
}

#[test]
#[ignore = "requires PORT_D3D11_SDL_SOURCE, Zig and reusable Metal 4 archives"]
fn external_sdl2_prepared_playback() {
    exercise(true);
}
