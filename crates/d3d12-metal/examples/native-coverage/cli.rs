use crate::{
    input::Input,
    report::{Key, Phase},
    requests::inspect,
};
use dxil_metal::{
    native::compiler_fingerprint, pso_manifest::RECORDS_FILE, BackendKind, CompilerPolicy,
};
use std::{
    collections::BTreeSet,
    env,
    ffi::OsString,
    io::{self, Write},
    os::unix::process::CommandExt,
    path::PathBuf,
    process::Command,
};

const USAGE: &str = "\
native-coverage [--metallib | --pso] [--jobs N] [--msl-cache-mib N [--stage-index FILE SHA256]] [--validate-recipe KEY]... [--mixed-fingerprint] [--require-all] [--deny-source-notes] [--json] MANIFEST

Read a records.p2m file or its directory and verify every referenced blob.
By default translate original stages to MSL. --metallib builds strict native
libraries. --pso also links through the local Metal renderer. Neither dispatches.
--jobs N allows 1 to 64 concurrent DXBC/DXIL library groups (default 1).
Translation scans and device links remain serial.
--msl-cache-mib N shares identical generated DXBC/DXIL MSL during a build
(1 to 1024 MiB, off by default). Each recipe still needs its own checks.
--stage-index FILE SHA256 imports exact standalone libraries from a trusted
check_d3d_capture.py run. Requires --msl-cache-mib. Pins and rechecks every
matched stage after translation. An unlisted key uses the normal compiler.
--validate-recipe limits these builds to exact portable_recipe_key values.
All inputs are still checked and translated. Every named recipe must pass.
--mixed-fingerprint additionally identifies the unfiltered prefer-native build
in a separate process (requires the reference tools). No selection is written.
--json writes the full report to stdout. The summary always goes to stderr.
Invalid inputs, incomplete inventories and errors fail. --require-all also
fails if any recipe is unsupported at the requested step.
--deny-source-notes fails if any reviewed stage has a source note. It keeps
all evidence and applies to the entire inventory, including unbuilt recipes.";

// Set process-wide renderer policy before initializing Metal or any global
// cache. Re-exec avoids mutating the environment of a multithreaded process.
pub fn isolated_command(exe: &std::path::Path) -> Command {
    let mut command = Command::new(exe);
    command
        .env("PORT_SHADER_COMPILER", "native")
        .env("PORT_SHADER_BACKEND", "inprocess")
        .env("PORT_SHADER_CACHE", "0")
        .env("PORT_SHADER_CACHE_FALLBACK", "0")
        .env("PORT_SHADER_MANIFEST", "0")
        .env("PORT_PSO_CACHE", "0")
        .env("PORT_PSO_MANIFEST", "0")
        .env_remove("PORT_METAL_PIPELINE_EXPORT")
        .env_remove("PORT_SHADER_SELECTION")
        .env_remove("PORT_SHADER_FINGERPRINT")
        .env_remove("AW2_SHADER_FINGERPRINT");
    command
}

fn mixed_identity() -> Result<String, String> {
    // Only fingerprint in this process. Loading reference libraries into the
    // strict validation process would compromise the evidence.
    let mut command = isolated_command(&env::current_exe().map_err(|e| e.to_string())?);
    let out = command
        .arg("--print-mixed-identity")
        .env("PORT_SHADER_COMPILER", "prefer-native")
        .output()
        .map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!(
            "mixed identity failed ({}) {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let fp = String::from_utf8(out.stdout).map_err(|e| e.to_string())?;
    let fp = fp.trim();
    if CompilerPolicy::from_namespace(fp) != Some(CompilerPolicy::PreferNative) {
        return Err("expected the unfiltered mixed compiler identity".into());
    }
    Ok(fp.into())
}

fn require_build_mode() -> Result<(), String> {
    if BackendKind::from_env() == Some(BackendKind::CacheOnly) {
        return Err(
            "build validation and mixed fingerprinting are disabled in cache-only mode".into(),
        );
    }
    Ok(())
}

pub fn recipe_key(value: &str) -> Result<Key, String> {
    u128::from_str_radix(value, 16)
        .ok()
        .map(Key)
        .filter(|key| key.to_string() == value)
        .ok_or_else(|| {
            "--validate-recipe needs a full 32-digit lowercase hexadecimal portable_recipe_key"
                .into()
        })
}

pub fn run() -> Result<u8, String> {
    run_with(env::args_os().skip(1).collect(), io::stdout())
}

pub fn run_with(args: Vec<OsString>, mut output: impl Write) -> Result<u8, String> {
    if args.len() == 1 && args[0] == "--print-mixed-identity" {
        require_build_mode()?;
        if env::var_os("PORT_SHADER_SELECTION").is_some() {
            return Err("mixed identity requires no selection".into());
        }
        writeln!(
            output,
            "{}",
            compiler_fingerprint(CompilerPolicy::PreferNative).map_err(|e| e.to_string())?
        )
        .map_err(|e| e.to_string())?;
        return Ok(0);
    }
    let (mut requested, mut json, mut require_all, mut mixed) =
        (Phase::Translate, false, false, false);
    let mut manifest = None;
    let mut jobs = None;
    let mut msl_cache_mib = None;
    let mut stage_index = None;
    let mut deny_source_notes = false;
    let mut build_recipes = BTreeSet::new();
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        match arg.to_str() {
            Some("-h" | "--help") => {
                writeln!(output, "{USAGE}").map_err(|e| e.to_string())?;
                return Ok(0);
            }
            Some("--json") => json = true,
            Some("--require-all") => require_all = true,
            Some("--deny-source-notes") => deny_source_notes = true,
            Some("--mixed-fingerprint") => mixed = true,
            Some("--msl-cache-mib") if msl_cache_mib.is_none() => {
                let mib = it
                    .next()
                    .and_then(|s| s.to_str())
                    .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
                    .and_then(|s| s.parse::<u32>().ok())
                    .filter(|n| (1..=1024).contains(n))
                    .ok_or("--msl-cache-mib needs an integer from 1 to 1024")?;
                msl_cache_mib = Some(mib);
            }
            Some("--stage-index") if stage_index.is_none() => {
                let file = it.next().ok_or("--stage-index needs FILE and SHA256")?;
                let pin = it
                    .next()
                    .and_then(|v| v.to_str())
                    .ok_or("--stage-index needs SHA256")?;
                stage_index = Some((PathBuf::from(file), pin));
            }
            Some("--jobs") => {
                if jobs.is_some() {
                    return Err("duplicate --jobs".into());
                }
                let count = it
                    .next()
                    .and_then(|s| s.to_str())
                    .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
                    .and_then(|s| s.parse::<usize>().ok())
                    .filter(|n| (1..=64).contains(n))
                    .ok_or("--jobs needs an integer from 1 to 64")?;
                jobs = Some(count);
            }
            Some("--validate-recipe") => {
                let key = recipe_key(it.next().and_then(|s| s.to_str()).unwrap_or_default())?;
                if !build_recipes.insert(key) {
                    return Err(format!("duplicate --validate-recipe {key}"));
                }
            }
            Some("--metallib") if requested == Phase::Translate => requested = Phase::Metallib,
            Some("--pso") if requested == Phase::Translate => requested = Phase::Link,
            _ if !arg.to_string_lossy().starts_with('-') && manifest.is_none() => {
                manifest = Some(PathBuf::from(arg))
            }
            _ => return Err(format!("unexpected argument {arg:?}\n{USAGE}")),
        }
    }
    let mut dir = manifest.ok_or(USAGE)?;
    if requested == Phase::Translate && msl_cache_mib.is_some() {
        return Err("--msl-cache-mib requires --metallib or --pso".into());
    }
    if stage_index.is_some() && msl_cache_mib.is_none() {
        return Err("--stage-index requires --msl-cache-mib".into());
    }
    if !build_recipes.is_empty() && requested == Phase::Translate {
        return Err("--validate-recipe requires --metallib or --pso".into());
    }
    if dir.file_name().is_some_and(|s| s == RECORDS_FILE) && !dir.is_dir() {
        dir.pop();
        if dir.as_os_str().is_empty() {
            dir.push(".");
        }
    }
    if requested >= Phase::Metallib || mixed {
        require_build_mode()?;
        let mut command = isolated_command(&env::current_exe().map_err(|e| e.to_string())?);
        if command
            .get_envs()
            .any(|(name, value)| env::var_os(name).as_deref() != value)
        {
            return Err(command.args(&args).exec().to_string());
        }
    }
    let input = Input::load(&dir)?;
    for key in &build_recipes {
        if !input.frames.contains_key(key) {
            return Err(format!("no verified record with portable_recipe_key {key}"));
        }
    }
    if let Some(mib) = msl_cache_mib {
        let pipeline = crate::validate::strict_pipeline()?;
        pipeline.enable_msl_reuse(mib).map_err(|e| e.to_string())?;
        if let Some((file, pin)) = stage_index {
            pipeline
                .reuse_standalone_libraries(&file, pin)
                .map_err(|e| e.to_string())?;
        }
    }
    let Ok(report) = inspect(
        input,
        requested,
        mixed.then(mixed_identity).transpose(),
        build_recipes,
        jobs.unwrap_or(1),
    ) else {
        // Restore serial cache admission and retry order from a fresh pipeline
        // and lifecycle trace. No partial report has reached stdout.
        eprintln!("Discarding the partial scan. Restarting the entire scan with --jobs 1. Counts will describe the fresh process only.");
        let mut serial = args;
        let flag = serial
            .iter()
            .position(|s| s == "--jobs")
            .expect("parallel scan");
        serial[flag + 1] = "1".into();
        return Err(
            isolated_command(&env::current_exe().map_err(|e| e.to_string())?)
                .args(serial)
                .exec()
                .to_string(),
        );
    };
    report.print();
    if json {
        let mut out = io::BufWriter::new(output);
        serde_json::to_writer(&mut out, &report).map_err(|e| e.to_string())?;
        out.write_all(b"\n")
            .and_then(|_| out.flush())
            .map_err(|e| e.to_string())?;
    }
    if deny_source_notes && report.summary.totals.recipes_with_notes != 0 {
        eprintln!("--deny-source-notes rejected the reported source decisions");
        return Ok(4);
    }
    Ok(report.exit_code(require_all))
}
