//! Explicit hardware tests using the Windows SDK interfaces in an x86-64 PE.
//! The SHDR cases also replay in a fresh process with just the shader cache.
#![cfg(all(target_os = "macos", target_arch = "aarch64"))]

#[path = "shader_playback/dxbc.rs"]
mod dxbc_evidence;
mod guest_corpus_common;
mod shader_playback;

use dxbc_evidence::{check_entries, evidence, guest_policy, Evidence};
use dxil_metal::pso_manifest::{PortablePsoManifest, PsoRecipe};
use dxil_metal::{dxbc::build_container, BackendKind};
use guest_corpus_common::{compile_c_guest, find_zig, wait_with_timeout, TempDir};
use shader_playback::Tools;
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

fn words(w: &[u32]) -> Vec<u8> {
    w.iter().flat_map(|x| x.to_le_bytes()).collect()
}

fn signature(name: &str, system: u32, mask: u32) -> Vec<u8> {
    let mut s = words(&[1, 8, 32, 0, system, 3, 0, mask]);
    s.extend_from_slice(name.as_bytes());
    s.push(0);
    s.resize(s.len().next_multiple_of(4), 0);
    s
}

// SM4 RDEF for "cbuffer Params : register(b2) { float4 tint; }".
fn color_reflection(minor: u32) -> Vec<u8> {
    #[rustfmt::skip]
    let mut rdef = words(&[
        1, 28, 1, 52, 0xffff_0400 | minor, 0, 0,
        124, 1, 84, 16, 0, 0,       // constant buffer
        124, 0, 0, 0, 0, 2, 1, 0,  // binding
        132, 0, 16, 2, 108, 0,     // variable
        0x0003_0001, 0x0004_0001, 0, 0, // float vector, one row, four columns
    ]);
    rdef.extend_from_slice(b"Params\0\0tint\0\0\0\0");
    rdef
}

#[derive(Clone, Copy, PartialEq)]
enum Case {
    Color,
    Sample,
    Geometry,
    Stream,
    Instanced,
}

// Project-authored SM4 token streams. Keep SHDR and the original signature
// chunks in the request all the way through the portable shader manifest.
fn shaders(minor: u32, case: Case) -> Vec<Vec<u8>> {
    let model = 0x40 | minor;
    #[rustfmt::skip]
    let vs = if case == Case::Instanced {
        words(&[
            0x0001_0000 | model, 20,
            0x0300_005f, 0x0010_10f2, 0,                   // dcl_input v0
            0x0300_005f, 0x0010_10f2, 1,                   // dcl_input v1
            0x0400_0067, 0x0010_20f2, 0, 1,                // dcl_output_siv o0, position
            0x0700_0000, 0x0010_20f2, 0, 0x0010_1e46, 0, 0x0010_1e46, 1, // add o0, v0, v1
            0x0100_003e,
        ])
    } else {
        words(&[
            0x0001_0000 | model, 15,
            0x0300_005f, 0x0010_10f2, 0,                   // dcl_input v0
            0x0400_0067, 0x0010_20f2, 0, 1,                // dcl_output_siv o0, position
            0x0500_0036, 0x0010_20f2, 0, 0x0010_1e46, 0, // mov o0, v0
            0x0100_003e,                                   // ret
        ])
    };
    #[rustfmt::skip]
    let ps = if case == Case::Sample {
        words(&[
            model, 27,
            0x0400_0059, 0x0020_8e46, 2, 1,          // dcl_constantbuffer cb2[1]
            0x0300_005a, 0x0010_6000, 1,             // dcl_sampler s1
            0x0400_1858, 0x0010_7000, 3, 0x5555,     // dcl_resource_texture2d (float) t3
            0x0300_0065, 0x0010_20f2, 0,             // dcl_output o0
            0x0a00_0045, 0x0010_20f2, 0, 0x0020_8e46, 2, 0,
            0x0010_7e46, 3, 0x0010_6000, 1,         // sample o0, cb2[0], t3, s1
            0x0100_003e,
        ])
    } else {
        words(&[
            model, 16,
            0x0400_0059, 0x0020_8e46, 2, 1,          // dcl_constantbuffer cb2[1]
            0x0300_0065, 0x0010_20f2, 0,             // dcl_output o0
            0x0600_0036, 0x0010_20f2, 0, 0x0020_8e46, 2, 0, // mov o0, cb2[0]
            0x0100_003e,
        ])
    };
    let empty = words(&[0, 8]);
    let target = signature("SV_Target", 0, 0xf);
    let rdef = color_reflection(minor);
    let mut ps_parts = Vec::new();
    if case != Case::Sample {
        ps_parts.push((*b"RDEF", rdef.as_slice()));
    }
    ps_parts.extend([
        (*b"ISGN", empty.as_slice()),
        (*b"OSGN", &target),
        (*b"SHDR", &ps),
    ]);
    let input = if case == Case::Instanced {
        let mut s = words(&[2, 8, 56, 0, 0, 3, 0, 0xf0f, 65, 0, 0, 3, 1, 0xf0f]);
        s.extend_from_slice(b"POSITION\0OFFSET\0");
        s
    } else {
        signature("POSITION", 0, 0xf0f)
    };
    let mut stages = vec![
        build_container(&[
            (*b"ISGN", &input),
            (*b"OSGN", &signature("SV_Position", 1, 0xf)),
            (*b"SHDR", &vs),
        ]),
        build_container(&ps_parts),
    ];
    if matches!(case, Case::Geometry | Case::Stream) {
        // A single point cannot cover the viewport unless the GS emits the
        // triangle. The two input levels use their own gs_4_0 / gs_4_1 bytes.
        let mut gs = vec![
            0x0002_0000 | model,
            39,
            0x0100_085d, // dcl_inputprimitive point
            0x0100_285c, // dcl_outputtopology trianglestrip
            0x0200_005e,
            3, // dcl_maxout 3
            0x0400_0067,
            0x0010_20f2,
            0,
            1, // dcl_output_siv o0, position
        ];
        for (x, y) in [(-1f32, 1f32), (3., 1.), (-1., -3.)] {
            gs.extend([
                0x0800_0036,
                0x0010_20f2,
                0,
                0x0000_4002, // mov o0, l(x,y,0,1)
                x.to_bits(),
                y.to_bits(),
                0,
                1f32.to_bits(),
                0x0100_0013, // emit
            ]);
        }
        // CUT ends the strip. EMITTHENCUT (20) would emit an unwritten fourth vertex.
        gs.extend([0x0100_0009, 0x0100_003e]); // cut, ret
        stages.push(build_container(&[
            (*b"ISGN", &words(&[0, 8])),
            (*b"OSGN", &signature("SV_Position", 1, 0xf)),
            (*b"SHDR", &words(&gs)),
        ]));
    }
    stages
}

fn run(root: &Path, exe: &Path, mode: &str, needs_dxc: bool) -> guest_corpus_common::RunResult {
    let dir = root.join(mode);
    let cache = if mode == "miss" { &dir } else { root };
    for name in ["logs", "drive", "aot", "ctl", "home"] {
        fs::create_dir_all(dir.join(name)).unwrap();
    }
    if mode == "miss" {
        // Keep the requested namespace discoverable but omit every artifact.
        // This exercises the actual stage miss even with a strict player.
        for entry in fs::read_dir(root.join("shaders")).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                fs::create_dir_all(cache.join("shaders").join(entry.file_name())).unwrap();
            }
        }
    }
    let runner = env!("CARGO_BIN_EXE_port-runner");
    let mut cmd = if mode != "compile" {
        shader_playback::command(runner, Tools::None)
    } else if !needs_dxc && guest_policy() == dxil_metal::CompilerPolicy::Native {
        shader_playback::command(runner, Tools::Metal)
    } else {
        Command::new(runner)
    };
    cmd.arg("--pe")
        .arg(exe)
        .arg("--report-json")
        .arg(dir.join("report.json"))
        .env("PORT_HEADLESS", "1")
        .env("PORT_D3D11", "0")
        .env("PORT_SHADER_COMPILER", guest_policy().as_str())
        .env("PORT_AOT", "0")
        .env("PORT_AOT_DIR", dir.join("aot"))
        .env("PORT_LOG_DIR", dir.join("logs"))
        .env("PORT_CONTROL_DIR", dir.join("ctl"))
        .env("TRANSLATOR_HOME", dir.join("drive"))
        .env("AW2_DRIVE_C", dir.join("drive"))
        .env("PORT_PREWARM_SHADERS", "0")
        .env("PORT_PSO_HYDRATE", "0")
        .env("PORT_SHADER_CACHE", cache.join("shaders"))
        .env("PORT_SHADER_CACHE_FALLBACK", "0")
        .env("PORT_SHADER_MANIFEST", dir.join("manifest"))
        .env("PORT_SHADER_MANIFEST_FALLBACK", "0")
        .env(
            "PORT_PSO_CACHE",
            if mode == "prepared" {
                root.join("cache/pso")
            } else {
                dir.join("pso")
            },
        )
        .env("PORT_PSO_MANIFEST", dir.join("recipes"))
        .env("PORT_PSO_MANIFEST_FALLBACK", "0")
        .env("RUST_LOG", "info,d3d11_shader=debug")
        .env("MTL_DEBUG_LAYER", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    // Let an integrated producer expose its own stage-selection diagnostics.
    // Keep the D3D warnings required by the negative cases.
    let trace = std::env::var("RUST_LOG").ok();
    if let Some(filters) = &trace {
        cmd.env(
            "RUST_LOG",
            format!("info,{filters},d3d=info,d3d11_shader=debug"),
        );
    }
    if mode != "compile" {
        cmd.env("PORT_SHADER_BACKEND", "cache-only")
            .env("HOME", dir.join("home"))
            .env("PATH", dir.join("home"))
            .env("PORT_SHADERD", dir.join("absent"));
    }
    let mut result = wait_with_timeout(cmd.spawn().unwrap(), Duration::from_secs(90));
    result
        .log
        .push_str(&fs::read_to_string(dir.join("logs/port-runner.log")).unwrap_or_default());
    if trace.is_some() {
        eprintln!("{mode} runner log\n{}", result.log);
    }
    shader_playback::check_metal(&result.log);
    assert!(
        !result.log.contains("panicked at"),
        "{mode}\n{}",
        result.log
    );
    // draw.c deliberately draws again after dropping the last guest references.
    // Check the unbinding diagnostics independently of the final Map result.
    for expected in [
        "D3D10 draw rejected input layout: missing input POSITION0",
        "D3D10 draw requires a vertex shader",
    ] {
        assert!(
            result.log.contains(expected),
            "{mode} missing {expected}\n{}",
            result.log
        );
    }
    result
}

fn compile_guest(root: &Path, header: &str) -> std::path::PathBuf {
    fs::write(root.join("shaders.h"), header).unwrap();
    compile_c_guest(
        &find_zig().expect("install Zig or set ZIG"),
        root,
        "d3d10_draw",
        include_str!("d3d10/draw.c"),
        &["d3d10", "kernel32"],
    )
}

fn exercise(case: Case, prepared: bool) {
    let tmp = TempDir::new("d3d10");
    let root = tmp.path();
    shader_playback::verify_sandbox(root);
    let mut header = format!(
        "#define HLSL 0\n#define SAMPLE {}\n#define GEOMETRY {}\n#define STREAM_OUT {}\n#define INSTANCED {}\n",
        u8::from(case == Case::Sample),
        u8::from(case == Case::Geometry),
        u8::from(case == Case::Stream),
        u8::from(case == Case::Instanced)
    );
    let originals = [shaders(0, case), shaders(1, case)];
    for (minor, stages) in originals.iter().enumerate() {
        for (name, bytes) in ["vs", "ps", "gs"].into_iter().zip(stages) {
            let values = bytes
                .iter()
                .map(u8::to_string)
                .collect::<Vec<_>>()
                .join(",");
            header.push_str(&format!(
                "static const unsigned char {name}{minor}[] = {{ {values} }};\n"
            ));
        }
    }
    let exe = compile_guest(root, &header);
    let policy = guest_policy();
    let expected: &[&str] = if case == Case::Geometry {
        &["vs", "ps", "gs", "vs", "ps", "gs"]
    } else {
        &["vs", "ps", "vs", "ps"]
    };
    let mut cold: Option<Evidence> = None;
    for mode in ["compile", "cache", "miss"]
        .into_iter()
        .chain(prepared.then_some("prepared"))
    {
        let result = run(root, &exe, mode, false);
        let log = &result.log;
        if case == Case::Stream {
            for marker in ["D3D10 STREAM sm4.0", "D3D10 STREAM sm4.1"] {
                assert!(log.contains(marker), "{mode} missing {marker}\n{log}");
            }
        }
        if mode == "miss" {
            assert!(
                log.contains("D3D10 draw failed") && log.contains("cache miss"),
                "{log}"
            );
            let (exit, outcome) = if policy == dxil_metal::CompilerPolicy::Msc {
                (2, "CLEAR")
            } else {
                assert!(log.contains("D3D11 rejected recording"), "{log}");
                (3, "REMOVED")
            };
            assert_eq!(result.exit_code, Some(exit), "{log}");
            for minor in 0..=1 {
                let marker = format!("D3D10 {outcome} sm4.{minor}");
                assert!(log.contains(&marker), "missing {marker}\n{log}");
            }
            assert!(!log.contains("D3D10 PASS"), "{log}");
            eprintln!("empty cache rejected both draws ({outcome})");
        } else {
            assert_eq!(result.exit_code, Some(0), "{mode}\n{log}");
            assert!(!log.contains("D3D10 draw failed"), "{mode}\n{log}");
            for marker in ["D3D10 PASS sm4.0", "D3D10 PASS sm4.1"] {
                assert!(log.contains(marker), "{mode} missing {marker}\n{log}");
            }
            let backend = (mode != "compile").then_some(BackendKind::CacheOnly);
            let actual = evidence(log, policy, backend, expected)
                .unwrap_or_else(|e| panic!("{mode}: {e}\\n{log}"));
            check_entries(&root.join("shaders"), &actual);
            if let Some(first) = &cold {
                assert_eq!(&actual, first, "replay changed installed stages");
            } else {
                cold = Some(actual);
            }
            eprintln!("{mode} passed SM4.0 and SM4.1 readback");
            if mode == "cache" {
                shader_playback::verify_stage_cache(
                    &root.join("cache/report.json"),
                    expected.len() as u64,
                );
            } else if mode == "prepared" {
                shader_playback::verify_playback(
                    &root.join("prepared/report.json"),
                    expected.len() as u64,
                    2,
                );
            }
        }
    }
    // The shared SM4 interpreter executes stream capture. Only the later
    // DrawAuto VS and PS should appear in the compiler manifests for that case.
    let originals = originals.map(|mut stages| {
        if case == Case::Stream {
            stages.truncate(2);
        }
        stages
    });
    let manifest =
        dxil_metal::manifest::Manifest::load_strict(root.join("compile/manifest")).unwrap();
    if policy == dxil_metal::CompilerPolicy::PreferNative {
        // Selection is for the whole linked program. Replaying an independent
        // stage would use a different key. Check every original below.
        assert!(
            manifest.entries.is_empty(),
            "mixed stages escaped their group"
        );
    } else {
        let recorded: Vec<_> = manifest
            .entries
            .iter()
            .map(|e| manifest.dxil(e).unwrap())
            .collect();
        for original in originals.iter().flatten() {
            assert!(
                recorded.contains(original),
                "missing original SHDR in shader manifest"
            );
        }
    }
    let recipes = PortablePsoManifest::load(root.join("compile/recipes")).unwrap();
    assert!(recipes.clean_tail);
    for (minor, stages) in originals.into_iter().enumerate() {
        let slot = if case == Case::Stream {
            0
        } else if minor == 1 && case == Case::Sample {
            17
        } else {
            1
        };
        assert!(
            recipes.entries.iter().any(|e| {
                let (vs, ps, gs, layout) = match &e.recipe {
                    PsoRecipe::Graphics {
                        vs_hash,
                        ps_hash: Some(ps),
                        input_layout,
                        ..
                    } => (*vs_hash, *ps, None, input_layout),
                    PsoRecipe::Geometry {
                        vs_hash,
                        ps_hash: Some(ps),
                        gs_hash,
                        input_layout,
                        ..
                    } => (*vs_hash, *ps, Some(*gs_hash), input_layout),
                    _ => return false,
                };
                recipes.read_blob(vs).unwrap() == stages[0]
                    && recipes.read_blob(ps).unwrap() == stages[1]
                    && gs.map(|h| recipes.read_blob(h).unwrap()).as_ref() == stages.get(2)
                    && layout.len() == if case == Case::Instanced { 2 } else { 1 }
                    && layout[0].semantic_name == "POSITION"
                    && layout[0].input_slot == slot
                    && (case != Case::Instanced
                        || (layout[1].semantic_name == "OFFSET"
                            && layout[1].input_slot == 2
                            && layout[1].input_slot_class == 1
                            && layout[1].instance_data_step_rate == 1))
            }),
            "missing original stages and input layout in PSO manifest"
        );
    }
}

#[test]
#[ignore = "requires Zig, a Metal 4 GPU and a configured shader producer"]
fn sm4_draw_readback() {
    exercise(Case::Color, false);
}

#[test]
#[ignore = "requires Zig, a Metal 4 GPU and a configured shader producer with texture sampling"]
fn sm4_sample_readback() {
    exercise(Case::Sample, false);
}

#[test]
#[ignore = "requires Zig, a Metal 4 GPU and a shader producer with geometry emulation"]
fn sm4_geometry_readback() {
    exercise(Case::Geometry, false);
}

#[test]
#[ignore = "requires Zig, a Metal 4 GPU and a configured shader producer"]
fn sm4_stream_output_readback() {
    exercise(Case::Stream, false);
}

#[test]
#[ignore = "requires Zig, a Metal 4 GPU and a configured shader producer"]
fn sm4_instanced_readback() {
    exercise(Case::Instanced, false);
}

#[test]
#[ignore = "requires Zig and reusable Metal 4 device archives"]
fn sm4_prepared_playback() {
    for case in [
        Case::Color,
        Case::Sample,
        Case::Geometry,
        Case::Stream,
        Case::Instanced,
    ] {
        exercise(case, true);
    }
}

#[test]
#[ignore = "requires Zig, DXC, a Metal 4 GPU and a DXIL shader producer"]
fn d3d10_compile_shader_readback() {
    let tmp = TempDir::new("d3d10-hlsl");
    let exe = compile_guest(
        tmp.path(),
        "#define HLSL 1\n#define SAMPLE 0\n#define GEOMETRY 0\n#define STREAM_OUT 0\n#define INSTANCED 0\n",
    );
    let result = run(tmp.path(), &exe, "compile", true);
    assert_eq!(result.exit_code, Some(0), "{}", result.log);
    assert!(result.log.contains("D3D10 PASS HLSL"), "{}", result.log);
    assert!(!result.log.contains("D3D10 draw failed"), "{}", result.log);
}
