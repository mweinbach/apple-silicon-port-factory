//! Optional reproduction against the unmodified Khronos SPIR-V files. See
//! src/vulkan_shader/program/tessellation/README.md for the two-process run.
#![cfg(all(target_os = "macos", feature = "metal"))]

use dxil_metal::{
    spirv_metal::{MetalTarget, MetalToolchain},
    vulkan_shader::program::{
        self, metal4, tessellation as tess, ExecutionModel as Model, Function, Stage,
    },
    vulkan_store::digest,
};
use objc2_metal::*;
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[path = "vulkan_tessellation/cases.rs"]
mod cases;
#[path = "vulkan_tessellation/gpu.rs"]
mod gpu;

const AUTHORED: &[&str] = &["phase", "quad"];
const TERRAIN: &str = "terrain_tessellation/glsl/terrain";
const ORIGINALS: &[&str] = &[
    "extended_dynamic_state2/glsl/tess",
    "extended_dynamic_state2/slang/tess",
    "patch_control_points/glsl/tess",
    "patch_control_points/hlsl/tess",
    "patch_control_points/slang/tess",
    "terrain_tessellation/glsl/terrain",
    "terrain_tessellation/hlsl/terrain",
    "terrain_tessellation/slang/terrain",
];

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../out/tess")
}
fn words(file: &Path) -> Vec<u32> {
    let bytes = fs::read(file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    assert_eq!(bytes.len() % 4, 0);
    bytes
        .chunks_exact(4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .collect()
}
fn stage(words: &[u32], model: Model) -> Stage<'_> {
    Stage {
        words,
        model: Some(model),
        entry: "main",
        specialization: &[],
    }
}

#[test]
#[ignore = "requires the external SPIR-V corpus, Apple offline tools and a physical Metal device"]
fn build_libraries() {
    let device = MTLCreateSystemDefaultDevice().unwrap();
    let tools = MetalToolchain::discover(MetalTarget::macos(26, 0)).unwrap();
    eprintln!("{} {}", device.name(), tools.identity());
    for (file, reason) in [
        ("read.tesc.spv", "possible cross-invocation read"),
        ("write.tesc.spv", "cannot prove disjoint control writes"),
    ] {
        let source = words(&root().join("authored").join(file));
        let failure = tess::translate(&[stage(&source, Model::TessellationControl)]).unwrap_err();
        assert!(
            matches!(&failure,dxil_metal::vulkan_shader::Failure::Unsupported(s) if s.contains(reason)),
            "{file}: {failure}"
        );
        eprintln!("refused {file} with {failure}");
    }
    let mut errors = vec![];
    for &name in AUTHORED.iter().chain(ORIGINALS) {
        let authored = AUTHORED.contains(&name);
        let src = root()
            .join(if authored { "authored" } else { "shaders" })
            .join(name);
        let c = words(&if authored {
            root().join("authored/phase.tesc.spv")
        } else {
            src.with_extension("tesc.spv")
        });
        let e = words(&src.with_extension("tese.spv"));
        if name == TERRAIN {
            let original = words(&src.with_extension("frag.spv"));
            let t = program::translate(&[stage(&original, Model::Fragment)]).unwrap();
            let bytes = tools.compile(&t.msl).unwrap();
            let dir = root().join("libraries").join(name);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("fragment.metallib"), &bytes).unwrap();
            let info = json!({"library":digest(&bytes),"functions":t.functions,"bindings":t.interface["reflection"]["bindings"]});
            fs::write(
                dir.join("fragment.json"),
                serde_json::to_vec_pretty(&info).unwrap(),
            )
            .unwrap();
        }
        let mut pair = [
            stage(&c, Model::TessellationControl),
            stage(&e, Model::TessellationEvaluation),
        ];
        let constants = [(9, 1.5f32.to_bits())];
        if authored {
            pair[0].specialization = &constants;
        }
        for (kind, stages) in [
            ("control", &pair[0..1]),
            ("evaluation", &pair[1..]),
            ("pair", &pair[..]),
        ] {
            let dir = root().join("libraries").join(name).join(kind);
            fs::create_dir_all(&dir).unwrap();
            let run = || -> Result<(), Box<dyn std::error::Error>> {
                let t = tess::translate(stages)?;
                let sources: Vec<_> = stages
                    .iter()
                    .map(|s| {
                        digest(
                            &s.words
                                .iter()
                                .flat_map(|w| w.to_le_bytes())
                                .collect::<Vec<_>>(),
                        )
                    })
                    .collect();
                let abi = tess::Interface::parse(&t.interface)?;
                let recorded: Vec<_> = abi
                    .control
                    .iter()
                    .chain(&abi.evaluation)
                    .map(|s| s.source_sha256.clone())
                    .collect();
                assert_eq!(recorded, sources);
                let debug = root().join("sources").join(name);
                fs::create_dir_all(&debug)?;
                fs::write(debug.join(format!("{kind}.metal")), &t.msl)?;
                if kind == "pair" {
                    let observer = gpu::observer(&tess::Interface::parse(&t.interface)?);
                    let bytes = tools.compile(&observer)?;
                    let parent = dir.parent().unwrap();
                    fs::write(parent.join("observer.metallib"), &bytes)?;
                    fs::write(parent.join("observer.sha256"), digest(&bytes))?;
                }
                let bytes = tools.compile(&t.msl)?;
                let info = json!({"functions":t.functions,"interface":t.interface,"library":digest(&bytes),"sources":sources});
                fs::write(dir.join("stage.metallib"), &bytes)?;
                fs::write(dir.join("stage.json"), serde_json::to_vec_pretty(&info)?)?;
                let library = program::load_library(&device, &bytes)?;
                tess::link(&device, &library, &t.functions, &t.interface)?;
                Ok(())
            };
            if let Err(err) = run() {
                errors.push(format!("{name} {kind} {err}"));
            } else {
                eprintln!("linked {name} {kind}");
            }
        }
    }
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

fn replay(names: &[&str], check: impl Fn(&gpu::Pipeline<'_>, &str)) {
    assert_eq!(
        std::env::var("PORT_SHADER_BACKEND").as_deref(),
        Ok("cache-only")
    );
    assert_eq!(
        std::env::var("PORT_SHADER_CACHE_FALLBACK").as_deref(),
        Ok("0")
    );
    assert!(std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .all(|p| !p.join("xcrun").exists()));
    let device = MTLCreateSystemDefaultDevice().unwrap();
    eprintln!("library-only replay on {}", device.name());
    for &name in names {
        for separate in [false, true] {
            objc2::rc::autoreleasepool(|_| {
                eprintln!("drawing {name}, separate={separate}");
                let p = gpu::Pipeline::load(&device, name, separate);
                check(&p, name);
            });
        }
    }
}

#[test]
#[ignore = "run after build_libraries with PORT_SHADER_BACKEND=cache-only"]
fn replay_authored() {
    replay(AUTHORED, |p, n| cases::authored(p, n == "quad"));
}

#[test]
#[ignore = "run after build_libraries with PORT_SHADER_BACKEND=cache-only"]
fn replay_originals() {
    replay(ORIGINALS, cases::original);
}
