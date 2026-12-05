//! Offline shader commands. The compiler and cache codecs live in dxil-metal.

mod args;
mod merge;

pub use merge::merge;

use super::{emit_json, usage_err};
use anyhow::{bail, Context, Result};
use dxil_metal::{
    formats::{
        self, GlslProfile, OfflineAction, OfflineOptions, OfflineShader, RootSelection,
        ShaderFormatId as Format,
    },
    hash::hash128,
    native::NativeBindings,
    spirv_metal::optimize_spirv,
    CompilerPolicy, Error, ErrorCode, ShaderProducer,
};
use port_factory::{
    gpu_shaders::{inspect_shader_file, read_shader_input, write_shader_outputs, ShaderInput},
    json_output::{exit_codes, shader, shader_inspect_data_json, JsonEnvelope, JsonObj, JsonValue},
};
use std::{
    borrow::Cow,
    fs,
    path::{Path, PathBuf},
};

const COMMAND: &str = "shader-convert";

pub(super) fn help(args: &[String], command: &str, text: &str) -> Option<i32> {
    if !args.iter().any(|s| s == "--help" || s == "-h") {
        return None;
    }
    if args.iter().any(|s| s == "--json") {
        return Some(emit_json(&JsonEnvelope::ok(
            command,
            JsonObj::new().str("help", text).build(),
        )));
    }
    println!("{text}");
    Some(exit_codes::OK)
}

pub fn inspect(args: &[String]) -> Result<i32> {
    let usage = "usage: port-factory shader-inspect FILE_OR_DIR... [--json]\n       port-factory shader-inspect PE --offset N [--source-out FILE] [--json]\nInspect shader headers and public functions. Verify .aw2s checksums and report recorded metadata.\nFor desktop OpenGL source, use shader-convert --compiler opengl --msl-only --json with the stage.";
    if let Some(code) = help(args, "shader-inspect", usage) {
        return Ok(code);
    }
    let mut files = Vec::new();
    let mut json = false;
    let mut offset = None;
    let mut source_out = None;
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        if arg == "--json" {
            json = true;
        } else if arg == "--offset" && offset.is_none() {
            offset = Some(args::offset(args.next().ok_or_else(|| usage_err(usage))?)?);
        } else if arg == "--source-out" && source_out.is_none() {
            source_out = Some(Path::new(args.next().ok_or_else(|| usage_err(usage))?));
        } else if arg.starts_with('-') {
            return Err(usage_err(format!("unknown shader-inspect option {arg:?}")));
        } else {
            let path = PathBuf::from(arg);
            if path.is_dir() {
                let mut entries = fs::read_dir(path)?
                    .map(|e| e.map(|v| v.path()))
                    .collect::<std::io::Result<Vec<_>>>()?;
                entries.sort();
                files.extend(entries.into_iter().filter(|p| p.is_file()));
            } else if path.is_file() {
                files.push(path);
            } else {
                return Err(usage_err(format!("path does not exist: {arg}")));
            }
        }
    }
    if files.is_empty()
        || (offset.is_some() && files.len() != 1)
        || (source_out.is_some() && offset.is_none())
    {
        return Err(usage_err(usage));
    }
    // Surface bad entries even in directory mode. Skipping a corrupt record
    // would make a partial inventory look complete.
    let mut inspected = Vec::new();
    for path in files {
        let info = if let Some(off) = offset {
            let input = read_shader_input(&path, Some(off))?;
            let name = format!("{}@{off:#x}", path.display());
            let info = formats::inspect_shader_bytes(&name, None, &input.bytes)?;
            if let Some(out) = source_out {
                write_shader_outputs(&[&path], &[(out, &input.bytes)])?;
            }
            info
        } else {
            inspect_shader_file(&path)?
        };
        if json {
            inspected.push(info);
        } else {
            print!("{}", info.format_summary());
            if let Some(record) = &info.cached {
                print_threadgroup_memory(record.producer, &record.reflection.json);
            }
        }
    }
    if json {
        return Ok(emit_json(&JsonEnvelope::ok(
            "shader-inspect",
            shader_inspect_data_json(&inspected),
        )));
    }
    Ok(exit_codes::OK)
}

fn print_threadgroup_memory(producer: ShaderProducer, metadata: &str) {
    if producer != ShaderProducer::Naga {
        return;
    }
    let Ok(value) = port_factory::json_output::parse_json(metadata) else {
        return;
    };
    if let Some(args) = value
        .get("threadgroup_memory")
        .and_then(JsonValue::as_array)
    {
        for arg in args {
            if let (Some(index), Some(length)) = (
                arg.get("index").and_then(JsonValue::as_u64),
                arg.get("length").and_then(JsonValue::as_u64),
            ) {
                println!(
                    "Before dispatch call setThreadgroupMemoryLength:{length} atIndex:{index}"
                );
            }
        }
    }
}

fn diagnostic(e: &Error) -> &'static str {
    match e {
        Error::Unsupported(_)
        | Error::Convert {
            code: ErrorCode::UnsupportedInstruction,
            ..
        } => "unsupported",
        Error::InvalidInput(_) => "invalid_input",
        Error::StageMismatch { .. } => "stage_mismatch",
        Error::Load(_) => "unavailable",
        Error::Helper(_) => "helper",
        Error::Io(_) => "io",
        Error::Convert { .. } | Error::Metal(_) => "compiler",
    }
}

fn configure(args: &args::Args<'_>, format: Format) -> Result<()> {
    if args.compiler == Some("opengl") {
        if format != Format::GlslSource {
            return Err(usage_err("--compiler opengl requires GLSL source"));
        }
        if let Some(flag) = args.naga_option {
            return Err(usage_err(format!(
                "{flag} cannot override the OpenGL binding or coordinate conventions"
            )));
        }
        if let Some((target, _)) = &args.target {
            std::env::set_var("PORT_SHADER_TARGET", target);
        }
        return Ok(());
    }
    if let Some(flag) = args.naga_option {
        if !matches!(
            format,
            Format::VulkanSpirvBinary | Format::WgslSource | Format::GlslSource
        ) {
            return Err(usage_err(format!("{flag} requires SPIR-V, WGSL or GLSL")));
        }
    }
    // This command runs once, before any helper, Metal device or compiler is
    // opened. The pipeline and its workers must see the identical settings.
    if matches!(
        format,
        Format::DxbcDxilSm6
            | Format::DxbcFxcSm4_5
            | Format::DxilRawBitcode
            | Format::D3dTokensSm1_3
    ) {
        if let Some(name) = args.compiler {
            let policy = name
                .parse::<CompilerPolicy>()
                .map_err(|e| usage_err(e.to_string()))?;
            if format == Format::D3dTokensSm1_3 && policy == CompilerPolicy::Msc {
                return Err(usage_err("SM1–3 requires native compilation"));
            }
            std::env::set_var("PORT_SHADER_COMPILER", policy.as_str());
        }
        if let Some((target, _)) = &args.target {
            std::env::set_var("PORT_SHADER_TARGET", target);
        }
    } else if let Some(name) = args.compiler {
        let expected = match format {
            Format::VulkanSpirvBinary | Format::WgslSource | Format::GlslSource => "naga",
            Format::MetalMslSource => "metal",
            _ => {
                return Err(usage_err(format!(
                    "{} has no selectable compiler",
                    format.code()
                )))
            }
        };
        if name != expected {
            if format == Format::GlslSource {
                return Err(usage_err(
                    "GLSL requires --compiler naga or --compiler opengl",
                ));
            }
            return Err(usage_err(format!(
                "{} requires --compiler {expected}",
                format.code()
            )));
        }
    }
    if matches!(format, Format::MetalMetallib | Format::TranslatorAw2sCache) {
        if !args.outputs.contains_key("--out") && !args.outputs.contains_key("--aw2s-out") {
            return Err(usage_err("input is already compiled. Use shader-inspect, or request an explicit copy/extraction with --out or --aw2s-out"));
        }
        if format == Format::MetalMetallib && args.outputs.contains_key("--aw2s-out") {
            return Err(usage_err(
                "a raw library has no recorded cache key or reflection to export as .aw2s",
            ));
        }
    }
    Ok(())
}

fn input_report(args: &args::Args<'_>, input: &ShaderInput, report: JsonObj) -> JsonObj {
    report
        .str("input", args.input.display().to_string())
        .opt_str("compiler_requested", args.compiler.map(str::to_owned))
        .val(
            "file_offset",
            input
                .file_offset
                .map_or(JsonValue::Null, |n| JsonValue::UInt(n as u64)),
        )
        .str("input_hash", format!("{:032x}", hash128(&input.bytes)))
        .usize("input_bytes", input.bytes.len())
        .val(
            "outputs",
            JsonValue::Object(
                args.outputs
                    .iter()
                    .map(|(flag, path)| {
                        (
                            flag.trim_start_matches('-').into(),
                            JsonValue::Str(path.display().to_string()),
                        )
                    })
                    .collect(),
            ),
        )
}

fn clean_spirv(args: &args::Args<'_>, input: &ShaderInput, file: &Path) -> Result<i32> {
    if formats::cache_only(None) {
        bail!("cache-only mode forbids SPIR-V optimization");
    }
    let optimized = optimize_spirv(&input.bytes)?;
    write_shader_outputs(&[&args.input], &[(file, &optimized.bytes)])?;
    let action = if optimized.changed() {
        "optimize-spirv"
    } else {
        "unchanged"
    };
    let report = input_report(args, input, JsonObj::new())
        .str("action", action)
        .bool("converted", false)
        .bool("changed", optimized.changed())
        .usize("removed_nops", optimized.removed_nops)
        .usize(
            "removed_dead_instructions",
            optimized.removed_dead_instructions,
        )
        .str("spirv_hash", format!("{:032x}", hash128(&optimized.bytes)))
        .build();
    if args.json {
        return Ok(emit_json(&JsonEnvelope::ok(COMMAND, report)));
    }
    println!(
        "{action}  {}  removed {} Nops and {} dead instructions",
        file.display(),
        optimized.removed_nops,
        optimized.removed_dead_instructions
    );
    Ok(exit_codes::OK)
}

fn summary(args: &args::Args<'_>, input: &ShaderInput, s: &OfflineShader) {
    println!(
        "{}  {}  {}",
        s.action.as_str(),
        s.source_format.code(),
        args.input.display()
    );
    if let Some(off) = input.file_offset {
        println!("Embedded shader at {off:#x}");
    }
    let r = s.reflection();
    println!(
        "Producer {}  {:?}  Metal entry {}",
        s.producer().as_str(),
        r.stage,
        r.function_name
    );
    if let Some(d) = &s.direct {
        println!(
            "Policy {}  root {}{}{}",
            d.policy.as_str(),
            d.root_origin,
            d.root
                .as_ref()
                .map(|r| format!(" {:032x}", r.canonical_hash()))
                .unwrap_or_default(),
            if d.overrides_embedded {
                " (explicit override of embedded signature)"
            } else {
                ""
            }
        );
        if let Some(reason) = &d.fallback {
            println!("{reason}");
        }
    }
    if let Some(NativeBindings::OpenGl(gl)) = s.native_bindings() {
        println!(
            "OpenGL stage with {} uniforms and {} blocks. Use --json for the guest layout and Metal slots",
            gl.uniforms.len(),
            gl.blocks.len()
        );
    }
    if matches!(s.producer(), ShaderProducer::Msl | ShaderProducer::Metallib) {
        println!("Only the public entry and stage are available");
    } else {
        println!("{} reflected resource locations", r.resources.len());
    }
    if let Some(size) = r.threadgroup_size() {
        println!("Threadgroup {size:?}");
    }
    print_threadgroup_memory(s.producer(), &r.json);
    if let Some(lib) = s.compiled() {
        println!(
            "Library {} bytes  hash {:032x}",
            lib.metallib.len(),
            hash128(&lib.metallib)
        );
        if let Some(t) = formats::library_target(&lib.metallib) {
            println!(
                "Deployment {} {}.{}",
                t.platform.sdk(),
                t.min_os.0,
                t.min_os.1
            );
        }
    }
    for (flag, file) in &args.outputs {
        println!("Wrote {flag} {}", file.display());
    }
}

fn export(
    args: &args::Args<'_>,
    input: &ShaderInput,
    s: &OfflineShader,
    root_bytes: Option<&[u8]>,
) -> Result<i32> {
    let show_msl = args.msl_only && !args.outputs.contains_key("--msl-out");
    let mut data = input_report(args, input, shader::report(s)).opt_str(
        "root_input_hash",
        root_bytes.map(|b| format!("{:032x}", hash128(b))),
    );
    if show_msl {
        data = data.opt_str("msl", s.msl_source.clone());
    }
    let report = JsonEnvelope::ok(COMMAND, data.build());
    let mut files: Vec<(&Path, Cow<'_, [u8]>)> = Vec::new();
    let lib = || s.compiled().context("no compiled library is available");
    for (&flag, &file) in &args.outputs {
        let bytes = match flag {
            "--out" => Cow::Borrowed(lib()?.metallib.as_slice()),
            "--source-out" => {
                if matches!(s.action, OfflineAction::Copy | OfflineAction::Extract) {
                    bail!("compiled input does not contain the original source");
                }
                Cow::Borrowed(input.bytes.as_slice())
            }
            "--msl-out" => Cow::Borrowed(s.msl_source.as_deref()
                .with_context(|| format!("{} ({}) has no MSL output. Translate a supported original shader to obtain MSL", s.action.as_str(), s.producer().as_str()))?.as_bytes()),
            "--aw2s-out" if s.source_format == Format::TranslatorAw2sCache => Cow::Borrowed(input.bytes.as_slice()),
            "--aw2s-out" => Cow::Owned(formats::encode_aw2s(lib()?)),
            "--root-out" => Cow::Owned(s.direct.as_ref().and_then(|d| d.root.as_ref())
                .context("no global root signature was selected")?.to_blob()),
            "--reflection-out" => Cow::Owned(format!("{}\n", report.to_json_pretty()).into_bytes()),
            _ => unreachable!("checked output option"),
        };
        files.push((file, bytes));
    }
    let mut inputs = vec![args.input.as_path()];
    inputs.extend(args.root_file);
    let outputs: Vec<_> = files.iter().map(|(p, b)| (*p, b.as_ref())).collect();
    write_shader_outputs(&inputs, &outputs)?;
    if args.json {
        return Ok(emit_json(&report));
    }
    if show_msl {
        print!("{}", s.msl_source.as_deref().context("no generated MSL")?);
    } else {
        summary(args, input, s);
    }
    Ok(exit_codes::OK)
}

pub fn convert(argv: &[String]) -> Result<i32> {
    if let Some(code) = help(argv, COMMAND, args::HELP) {
        return Ok(code);
    }
    let args = args::parse(argv)?;
    let input = read_shader_input(&args.input, args.offset)?;
    let format = formats::detect_shader_format(Some(&args.input), &input.bytes);
    if let Some(file) = args.outputs.get("--spirv-out") {
        return clean_spirv(&args, &input, file);
    }
    configure(&args, format)?;
    let root_bytes = args
        .root_file
        .map(|p| fs::read(p).with_context(|| format!("read root signature {}", p.display())))
        .transpose()?;
    let root = match root_bytes.as_deref() {
        Some(bytes) => RootSelection::Exact(bytes),
        None if args.covering => RootSelection::Covering,
        None if args.linear => RootSelection::Linear,
        None => RootSelection::Auto,
    };
    let opts = OfflineOptions {
        shader: args.shader.clone(),
        root,
        glsl: if args.compiler == Some("opengl") {
            GlslProfile::OpenGl
        } else {
            GlslProfile::Vulkan
        },
        msl_only: args.msl_only,
        legacy_naga: args.legacy_naga,
        target: args.target.as_ref().map(|t| t.1),
    };
    match formats::process_shader(Some(&args.input), &input.bytes, &opts, None) {
        Ok(mut s) => {
            if s.action == OfflineAction::Extract && !args.outputs.contains_key("--out") {
                s.action = OfflineAction::Copy;
            }
            export(&args, &input, &s, root_bytes.as_deref())
        }
        Err(e) if args.json => {
            let data = JsonObj::new()
                .str("format_code", format.code())
                .str("kind", diagnostic(&e))
                .bool("converted", false)
                .build();
            Ok(emit_json(&JsonEnvelope::with_status(
                COMMAND,
                exit_codes::RUNTIME_ERROR,
                data,
                Some(e.to_string()),
            )))
        }
        Err(e) => Err(e.into()),
    }
}
