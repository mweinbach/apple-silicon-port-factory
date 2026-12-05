mod compile;
mod device;
mod input;
mod interface;
mod programs;
mod replay;
mod report;
#[cfg(test)]
mod tests;
mod validator;

use dxil_metal::{
    native::native_target,
    spirv_metal::{ApplePlatform, MetalToolchain},
};
use report::Level;
use serde_json::{json, Value};
use std::{
    env,
    ffi::OsString,
    io::{self, Write},
    path::PathBuf,
};

const USAGE: &str = "\
vulkan-coverage [OPTIONS] FILE_OR_DIRECTORY...
vulkan-coverage replay PACKAGE --report PRIOR_PSO_JSON --id INVENTORY_SHA256
                       [--report-sha256 SHA256] [--json] [--strict]

Replay compares fresh device links against a source report using only the
verified package libraries. A matching unsupported request remains unsupported.
Use --strict to require links for every packaged request.

Recursively inventory SPIR-V. Explicit files are inspected regardless of name.
Validate originals and optimizer outputs, then independently translate originals.

  --all-files            Inspect every regular file in the supplied roots
  --spirv-val PATH       Khronos validator (defaults to spirv-val on PATH)
  --target-env ENV       Vulkan validation environment (defaults to vulkan1.3)
  --scalar-block-layout, --uniform-buffer-standard-layout,
  --relax-block-layout, --workgroup-scalar-block-layout
                         Pass the named layout option to both validations
  --programs FILE        JSON array of ordered program groups (repeatable).
                         Extension entries also get independent singleton probes
  --no-auto-programs     Only probe the specified groups for extension stages.
                         Strict mode still requires coverage of every input
  --metallib             Also build libraries with the Xcode Metal tools
  --pso                  Also resolve device functions and link synthetic Metal
                         pipelines from supplied stages (macOS target only)
  --strict, --require-all Fail on unsupported entries or missing requested evidence
  --json                 Write the full JSON report to stdout
  -h, --help             Print this help

PORT_SHADER_TARGET selects the offline target. No Vulkan driver, draw or dispatch
is exercised. Exit 2 for usage/output failure, 3 for invalid originals or programs, 4 for
inventory, setup or compiler errors, 5 for remaining strict coverage gaps.";

#[derive(Debug)]
struct Options {
    roots: Vec<PathBuf>,
    all_files: bool,
    programs: Vec<PathBuf>,
    no_auto_programs: bool,
    validator: PathBuf,
    target_env: String,
    flags: Vec<String>,
    level: Level,
    strict: bool,
    json: bool,
}

fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Option<Options>, String> {
    let mut opts = Options {
        roots: vec![],
        all_files: false,
        programs: vec![],
        no_auto_programs: false,
        validator: "spirv-val".into(),
        target_env: "vulkan1.3".into(),
        flags: vec![],
        level: Level::Translation,
        strict: false,
        json: false,
    };
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let s = arg.to_str().ok_or("expected UTF-8 argument")?;
        match s {
            "-h" | "--help" => return Ok(None),
            "--json" => opts.json = true,
            "--all-files" => opts.all_files = true,
            "--no-auto-programs" => opts.no_auto_programs = true,
            "--strict" | "--require-all" => opts.strict = true,
            "--metallib" | "--pso" => {
                if opts.level != Level::Translation {
                    return Err("choose one of --metallib or --pso".into());
                }
                opts.level = if s == "--pso" {
                    Level::SyntheticLink
                } else {
                    Level::Metallib
                };
            }
            "--spirv-val" => opts.validator = args.next().ok_or("missing validator path")?.into(),
            "--programs" => opts
                .programs
                .push(args.next().ok_or("missing program list")?.into()),
            "--target-env" => {
                let value = args.next().ok_or("missing Vulkan environment")?;
                opts.target_env = match value.to_str() {
                    Some(
                        v @ ("vulkan1.0" | "vulkan1.1" | "vulkan1.1spv1.4" | "vulkan1.2"
                        | "vulkan1.3" | "vulkan1.4"),
                    ) => v.into(),
                    _ => return Err(format!("unknown Vulkan environment {value:?}")),
                };
            }
            "--scalar-block-layout"
            | "--uniform-buffer-standard-layout"
            | "--relax-block-layout"
            | "--workgroup-scalar-block-layout" => opts.flags.push(s.into()),
            "--" => {
                opts.roots.extend(args.map(PathBuf::from));
                break;
            }
            _ if s.starts_with('-') => return Err(format!("unknown flag {s:?}\n{USAGE}")),
            _ => opts.roots.push(arg.into()),
        }
    }
    if opts.roots.is_empty() {
        return Err(USAGE.into());
    }
    Ok(Some(opts))
}

fn setup<T>(errors: &mut Vec<String>, name: &str, result: Result<T, impl ToString>) -> Option<T> {
    result
        .map_err(|e| errors.push(format!("{name}: {}", e.to_string())))
        .ok()
}

fn untested_vulkan() -> Value {
    json!({
        "driver":"not_run","passthrough":"not_run","direct_moltenvk_abi":"not_checked",
        "application_pipeline":"not_run","dispatch":"not_run","draw":"not_run",
        "source_behavior":"not_proven",
    })
}

fn collect(opts: &Options) -> (report::Summary, Value) {
    let mut errors = vec![];
    let args = ["--target-env".into(), opts.target_env.clone()]
        .into_iter()
        .chain(opts.flags.clone())
        .collect();
    let validator = setup(
        &mut errors,
        "spirv-val",
        validator::Validator::open(&opts.validator, args),
    );
    let target = setup(&mut errors, "PORT_SHADER_TARGET", native_target());
    let tools = target
        .filter(|_| opts.level != Level::Translation)
        .and_then(|t| setup(&mut errors, "Metal toolchain", MetalToolchain::discover(t)));
    let device = if opts.level == Level::SyntheticLink && tools.is_some() {
        if target.unwrap().platform == ApplePlatform::MacOS {
            setup(&mut errors, "Metal device", device::Device::open())
        } else {
            errors.push("--pso needs a macOS library target".into());
            None
        }
    } else {
        None
    };
    let mut audit = compile::Audit {
        validator: validator.as_ref(),
        target,
        tools: tools.as_ref(),
        device: device.as_ref(),
        functions: Default::default(),
        programs: programs::Programs::read(&opts.programs, &mut errors),
    };
    audit.programs.no_auto = opts.no_auto_programs;
    let mut inventory = input::scan(&opts.roots, opts.all_files, |digest, bytes| {
        audit.inspect(digest, bytes)
    });
    let patches = audit.programs.run(
        &mut inventory.modules,
        tools.as_ref(),
        device.as_ref(),
        &mut errors,
    );
    let probes = device
        .as_ref()
        .map(|device| device.link(&mut inventory.modules, &audit.functions, &patches))
        .unwrap_or_default();
    let summary = report::summarize(
        &mut inventory.modules,
        &audit.programs.rows,
        &probes,
        inventory.errors.is_empty(),
        errors.is_empty(),
        opts.level,
        opts.strict,
    );
    for message in errors.iter().chain(&inventory.errors) {
        eprintln!("{message}");
    }
    let report = json!({
        "schema_version": 1, "requested": opts.level, "strict": opts.strict, "all_files":opts.all_files,
        "automatic_programs": !opts.no_auto_programs,
        "validator": {
            "requested": opts.validator.display().to_string(),
            "target_env": opts.target_env, "flags": opts.flags, "input": "stdin",
            "identity": validator.as_ref().map(|v| &v.identity),
        },
        "compiler": {
            "build": env!("PORT_SHADER_BUILD"),
            "optimizer": "dxil_metal::vulkan_shader::optimize_entry",
            "ordinary_msl": "dxil_metal::vulkan_shader::program::prepare_ordinary + PreparedShader::emit_vulkan",
            "ordinary_specialization": "module_defaults", "ordinary_bindings": "offline_direct_slots",
            "ordinary_point_size":"preserve_declared_vertex_output",
            "program_msl": "dxil_metal::vulkan_shader::program::translate",
            "program_link": "dxil_metal::vulkan_shader::program::link",
            "target": target.map(|t| {
                let platform = match t.platform {
                    ApplePlatform::MacOS => "macos",
                    ApplePlatform::Ios => "ios",
                    ApplePlatform::IosSimulator => "ios-simulator",
                };
                format!("{platform}-{}.{}", t.min_os.0, t.min_os.1)
            }),
            "metal_toolchain": tools.as_ref().map(MetalToolchain::identity),
        },
        "device": device.as_ref().map(device::Device::identity),
        "ordinary_probes": probes,
        "program_lists":audit.programs.manifests, "programs":audit.programs.rows,
        "vulkan": untested_vulkan(),
        "setup_errors": errors, "inventory_errors": inventory.errors, "roots": inventory.roots,
        "summary": summary, "modules": inventory.modules,
    });
    (summary, report)
}

pub fn run() -> Result<u8, String> {
    let mut args = env::args_os().skip(1).peekable();
    if args.peek().is_some_and(|s| s == "replay") {
        args.next();
        if args.peek().is_some_and(|s| s == "--help" || s == "-h") {
            println!("{USAGE}");
            return Ok(0);
        }
        return replay::run(args);
    }
    let Some(opts) = parse(args)? else {
        println!("{USAGE}");
        return Ok(0);
    };
    let (s, report) = collect(&opts);
    let files = &s.files;
    let e = &files.all;
    eprintln!(
        "{} files, {} distinct modules. Original validation passed for {}, with {} invalid and {} errors.",
        files.modules,
        s.unique.modules,
        files.original.passed,
        files.original.invalid,
        files.original.error
    );
    eprintln!("{} entry occurrences. The optimizer changed {}, left {} unchanged and made {} rewrites. Ordinary MSL covered {}, with {} unsupported and {} errors.",
        e.entries, e.changed, e.unchanged, e.rewrites, e.msl.passed, e.msl.unsupported, e.msl.error);
    eprintln!(
        "Optimizer results also include {} unsupported, {} errors and {} not run.",
        e.optimized_spirv.unsupported, e.optimized_spirv.error, e.optimized_spirv.not_run
    );
    if opts.level != Level::Translation {
        eprintln!(
            "{} ordinary entries built, {} distinct builds passed.",
            e.metallib.passed, s.unique.all.metallib.passed
        );
    }
    if opts.level == Level::SyntheticLink {
        eprintln!(
            "{} ordinary entry occurrences resolved, {} participated in synthetic Metal links.",
            e.device_function.passed, e.synthetic_link.passed
        );
        eprintln!("{} ordinary probes linked, including {} with a post-tessellation vertex. {} probes failed with errors.",
            s.ordinary_probes.passed, s.post_tessellation_probes.passed, s.ordinary_probes.error);
    }
    for (name, p) in [
        ("Requested", &s.requested_programs),
        ("Automatic", &s.automatic_programs),
    ] {
        eprintln!("{name} programs include {} groups, {} translated, {} libraries, {} with all exports resolved, {} linked.",
            p.groups,p.msl.passed,p.metallib.passed,p.device_functions.passed,p.link.passed);
        if p.groups != 0 {
            let errors = p.inputs.error
                + p.msl.error
                + p.metallib.error
                + p.device_functions.error
                + p.link.error;
            eprintln!("{name} programs had {} with invalid originals, {} invalid combinations, {} unsupported translations, {} unsupported links and {} errors.",
                p.inputs.invalid, p.msl.invalid, p.msl.unsupported, p.link.unsupported, errors);
        }
    }
    let d = &e.default_direct;
    eprintln!("At default specialization, {} entries participated in MSL, {} in a library, {} in resolved exports and {} in a Metal link.",
        d.msl,d.metallib,d.device_function,d.metal_link);
    eprintln!("No Vulkan pipeline, draw or dispatch tested. Complete requested offline coverage = {}. Exit {}.",
        s.coverage_complete, s.exit_code);
    if opts.json {
        write_report(&report)?;
    }
    Ok(s.exit_code)
}

fn write_report(report: &Value) -> Result<(), String> {
    let mut out = io::BufWriter::new(io::stdout().lock());
    serde_json::to_writer_pretty(&mut out, report).map_err(|e| e.to_string())?;
    out.write_all(b"\n")
        .and_then(|_| out.flush())
        .map_err(|e| e.to_string())
}
