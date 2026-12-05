mod gpu;
mod probe;
mod samples;
use dxil_metal::{
    pso_cache::library_from_file,
    spirv_metal::{MetalTarget, MetalToolchain},
    vulkan_shader::program::{self, ray, Function, FunctionKind, Stage, Translation},
    vulkan_shader::Failure,
};
use objc2_metal::*;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

fn stage_words(file: &Path, validator: &str) -> Vec<u32> {
    let status = Command::new(validator)
        .args(["--target-env", "vulkan1.4", "--scalar-block-layout"])
        .arg(file)
        .status()
        .unwrap();
    assert!(status.success(), "{}", file.display());
    let bytes = fs::read(file).unwrap();
    assert_eq!(bytes.len() % 4, 0);
    bytes
        .chunks_exact(4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .collect()
}

fn save(out: &Path, label: &str, t: Translation, tools: &MetalToolchain) {
    println!("building {label}");
    fs::write(out.join(format!("{label}.metal")), &t.msl).unwrap();
    let lib = tools.compile(&t.msl).unwrap();
    fs::write(out.join(format!("{label}.metallib")), lib).unwrap();
    let meta = serde_json::json!({"function":t.functions[0].name,"interface":t.interface});
    fs::write(
        out.join(format!("{label}.json")),
        serde_json::to_vec_pretty(&meta).unwrap(),
    )
    .unwrap();
}

fn group(files: &[PathBuf], validator: &str, mode: Option<u32>) -> Result<Translation, Failure> {
    let words: Vec<_> = files.iter().map(|f| stage_words(f, validator)).collect();
    let spec = [(0, mode.unwrap_or(0))];
    let stages: Vec<_> = words
        .iter()
        .map(|w| {
            let entries = program::entries(w).unwrap();
            let model = entries[0].0.unwrap();
            assert_eq!(entries[0].1, "main");
            let specialization = if mode.is_some()
                && matches!(
                    model,
                    program::ExecutionModel::RayGenerationKHR
                        | program::ExecutionModel::ClosestHitKHR
                ) {
                &spec[..]
            } else {
                &[]
            };
            Stage {
                words: w,
                model: Some(model),
                entry: "main",
                specialization,
            }
        })
        .collect();
    ray::translate(&stages)
}

fn samples(root: &Path, out: &Path, validator: &str, tools: &MetalToolchain) {
    let (mut single, mut dependent, mut scalar_only) = (0, 0, 0);
    let mut unique = std::collections::BTreeSet::new();
    let mut models = std::collections::BTreeMap::new();
    for family in [
        "basic",
        "position_fetch",
        "extended",
        "invocation_reorder",
        "reflection",
    ] {
        for lang in ["glsl", "hlsl", "slang"] {
            if (family == "reflection" && lang != "glsl")
                || (family == "invocation_reorder" && lang == "hlsl")
            {
                continue;
            }
            let mut dir = root.join(format!("ray_tracing_{family}"));
            if family != "reflection" {
                dir.push(lang);
            }
            let mut files = vec![dir.join("raygen.rgen.spv"), dir.join("miss.rmiss.spv")];
            if family == "reflection" {
                files.push(dir.join("missShadow.rmiss.spv"));
            }
            if family == "invocation_reorder" {
                for group in ["normal", "refraction", "flame"] {
                    files.push(dir.join(format!("closesthit_{group}.rchit.spv")));
                }
            } else {
                files.push(dir.join("closesthit.rchit.spv"));
            }
            let label = format!("{family}-{lang}");
            for file in &files {
                let original = stage_words(file, validator);
                *models
                    .entry(program::entries(&original).unwrap()[0].0.unwrap() as u32)
                    .or_insert(0) += 1;
                unique.insert(original);
                let plain = Command::new(validator)
                    .args(["--target-env", "vulkan1.4"])
                    .arg(file)
                    .output()
                    .unwrap();
                if !plain.status.success() {
                    let diagnostic = String::from_utf8_lossy(&plain.stderr);
                    assert_eq!(
                        file.strip_prefix(root).unwrap(),
                        Path::new("ray_tracing_reflection/closesthit.rchit.spv")
                    );
                    assert!(
                        diagnostic.contains("offset 12") && diagnostic.contains("scalar"),
                        "{diagnostic}"
                    );
                    scalar_only += 1;
                }
                let name = file
                    .file_name()
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .split('.')
                    .next()
                    .unwrap();
                match group(std::slice::from_ref(file), validator, None) {
                    Ok(t) => {
                        save(out, &format!("single-{label}-{name}"), t, tools);
                        single += 1;
                    }
                    Err(Failure::Unsupported(reason))
                        if reason.contains("requires miss and hit")
                            || reason.contains("needs other shader records") =>
                    {
                        dependent += 1;
                    }
                    Err(e) => panic!("{}: {e}", file.display()),
                }
            }
            if family == "invocation_reorder" && lang == "slang" {
                assert!(
                    matches!(group(&files,validator,None),Err(Failure::Invalid(s)) if s.contains("payload mismatch"))
                );
                println!("rejected {label} with incompatible incoming miss payload");
                continue;
            }
            save(out, &label, group(&files, validator, None).unwrap(), tools);
            if family == "extended" || family == "invocation_reorder" {
                save(
                    out,
                    &format!("{label}-bary"),
                    group(&files, validator, Some(1)).unwrap(),
                    tools,
                );
            }
        }
    }
    assert_eq!(
        (single, dependent, scalar_only, unique.len()),
        (28, 13, 1, 36)
    );
    assert_eq!(
        models.into_iter().collect::<Vec<_>>(),
        [(5313, 12), (5316, 16), (5317, 13)]
    );
    println!("validated 41 files (36 distinct), 40 plain and 41 with scalar layout, 28 independent and 13 requiring a group");

    // A distinct input tuple, deliberately assembled from two directories.
    // The rejected same-directory tuple above never falls back to these stages.
    let folder = root.join("ray_tracing_invocation_reorder");
    let composed = [
        "slang/raygen.rgen.spv",
        "glsl/miss.rmiss.spv",
        "slang/closesthit_normal.rchit.spv",
        "slang/closesthit_refraction.rchit.spv",
        "slang/closesthit_flame.rchit.spv",
    ]
    .map(|name| folder.join(name));
    for (suffix, spec) in [("", None), ("-bary", Some(1))] {
        save(
            out,
            &format!("invocation_reorder-composed-slang-with-glsl-miss{suffix}"),
            group(&composed, validator, spec).unwrap(),
            tools,
        );
    }
}

struct Program {
    functions: [Function; 1],
    interface: serde_json::Value,
    plan: ray::Interface,
    pipeline: dxil_metal::pso_cache::ComputePipeline,
}

pub fn run() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [cmd, package] if cmd == "replay-zero-hit" => {
            samples::zero_hit(Path::new(package));
        }
        [cmd, root, out, validator] if cmd == "samples" => {
            fs::create_dir_all(out).unwrap();
            let tools = MetalToolchain::discover(MetalTarget::macos(26, 0)).unwrap();
            samples(Path::new(root), Path::new(out), validator, &tools);
        }
        [cmd, root, out, validator] if cmd == "authored" => {
            fs::create_dir_all(out).unwrap();
            let tools = MetalToolchain::discover(MetalTarget::macos(26, 0)).unwrap();
            probe::build(Path::new(root), Path::new(out), validator, &tools);
        }
        [cmd, out, filter @ ..] if cmd == "replay" && filter.len() <= 1 => {
            let gpu = gpu::Gpu::new();
            let device = &gpu.d;
            let mut count = 0;
            let mut first: Option<([Function; 1], serde_json::Value)> = None;
            let mut files: Vec<_> = fs::read_dir(out)
                .unwrap()
                .map(|f| f.unwrap().path())
                .collect();
            files.sort();
            for file in files {
                if !file.extension().is_some_and(|e| e == "json") {
                    continue;
                }
                let name = file.file_stem().unwrap().to_str().unwrap();
                if filter.first().is_some_and(|f| !name.starts_with(f)) {
                    continue;
                }
                println!("linking {name}");
                let meta: serde_json::Value =
                    serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
                let functions = [Function {
                    kind: FunctionKind::Kernel,
                    name: meta["function"].as_str().unwrap().to_owned(),
                }];
                let library = library_from_file(device, &file.with_extension("metallib"))
                    .unwrap_or_else(|e| {
                        eprintln!("offline ray library required for {name}: {e}");
                        std::process::exit(2)
                    });
                ray::link(device, &library, &functions, &meta["interface"]).unwrap();
                let interface = meta["interface"].clone();
                let mut invalid = interface.clone();
                invalid["argument_words"] = 0.into();
                assert!(ray::link(device, &library, &functions, &invalid).is_err());
                let plan = ray::Interface::decode(&interface, &functions).unwrap();
                let pipeline = ray::pipeline(device, &library, &functions, &interface).unwrap();
                if let Some((other, ref old_plan)) = &first {
                    if other != &functions {
                        assert!(
                            matches!(ray::link(device,&library,other,old_plan),Err(Failure::Invalid(s)) if s.contains("missing the exact ray export"))
                        );
                    }
                } else {
                    first = Some((functions.clone(), interface.clone()));
                }
                let p = Program {
                    functions,
                    interface,
                    plan,
                    pipeline,
                };
                println!("linked {name}");
                if name.starts_with("probe-") {
                    probe::check(&gpu, &p, name);
                } else {
                    samples::check(&gpu, &p, name);
                }
                println!("readback passed {name}");
                count += 1;
            }
            assert!(count > 0);
            println!("verified {count} libraries");
        }
        _ => panic!(
            "samples SHADERS OUT SPIRV_VAL | authored SPV_DIR OUT SPIRV_VAL | replay OUT [PREFIX] | replay-zero-hit PACKAGE"
        ),
    }
}
