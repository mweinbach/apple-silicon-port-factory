//! CLI subcommands for proactive graphics/shader/PSO/cubin/frame hazard audits:
//! `graphics-audit` (alias `dx12-audit`), `shader-audit`, `pso-audit`,
//! `cubin-audit`, and `frame-audit`.

use std::path::PathBuf;

use anyhow::Result;
use port_factory::gpu_audit::cubin::{audit_cubins, CubinAuditOptions, NaxMode};
use port_factory::gpu_audit::frames::{audit_frames, FrameAuditOptions};
use port_factory::gpu_audit::pso::{audit_pso_manifests, PsoAuditOptions};
use port_factory::gpu_audit::shaders::{audit_shaders, AuditProfile, ShaderAuditOptions};
use port_factory::gpu_audit::{audit_all, AuditReport, Severity, UnifiedOptions};
use port_factory::json_output::{exit_codes, JsonEnvelope, JsonObj};

use super::{emit_json, usage_err, ArgCursor};

fn maybe_help(args: &[String], cmd: &str, text: &str) -> Option<i32> {
    if args.is_empty() || args.iter().any(|a| a == "-h" || a == "--help") {
        if args.iter().any(|a| a == "--json") {
            return Some(emit_json(&JsonEnvelope::ok(
                cmd,
                JsonObj::new().str("help", text).build(),
            )));
        }
        println!("{text}");
        return Some(if args.is_empty() {
            exit_codes::USAGE_ERROR
        } else {
            exit_codes::OK
        });
    }
    None
}

fn finish(
    cmd: &str,
    mut report: AuditReport,
    json: bool,
    fail_on: Option<Severity>,
) -> Result<i32> {
    let failed = report.fails_threshold(fail_on);
    let code = if failed {
        exit_codes::VERIFICATION_FAILED
    } else {
        exit_codes::OK
    };
    if json {
        let mut env = JsonEnvelope::ok(cmd, report.to_json());
        env.ok = !failed;
        env.exit_code = code;
        println!("{}", env.to_json_pretty());
    } else {
        print!("{}", report.format_human());
    }
    Ok(code)
}

fn parse_fail_on(raw: &str) -> Result<Severity> {
    Severity::parse(raw)
        .ok_or_else(|| usage_err(format!("invalid --fail-on {raw:?} (expected error|warn|info)")))
}

fn parse_usize(raw: &str, flag: &str) -> Result<usize> {
    raw.parse::<usize>()
        .map_err(|_| usage_err(format!("invalid {flag} value {raw:?}")))
}

fn parse_f64(raw: &str, flag: &str) -> Result<f64> {
    raw.parse::<f64>()
        .map_err(|_| usage_err(format!("invalid {flag} value {raw:?}")))
}

pub fn cmd_shader_audit(args: &[String]) -> Result<i32> {
    let help = "usage: port-factory shader-audit <FILE_OR_DIR...> [options]\n\
                Accepts .dxil/.dxbc/.cso files, ShaderCache manifests (records.aw2m), or directories.\n\
                Options:\n\
                \x20 --deep, --check-native  Translate standalone CS/VS/PS via native_dxil/native_dxbc\n\
                \x20                         and inspect MSL for Inf/NaN, RWTexture3D writes, UAV ordering & gaps\n\
                \x20 --profile strict|compat|both\n\
                \x20                         Translation profile for --deep (default: strict)\n\
                \x20 --compile-msl           Also compile translated MSL with MTLDevice (macOS, implies --deep)\n\
                \x20 --embedded              Extract and scan embedded DXBC chunks inside .exe/.dll files\n\
                \x20 --jobs N                Worker thread count (default: min(cpus, 8))\n\
                \x20 --max-samples N         Max sample labels per finding (default: 8)\n\
                \x20 --fail-on error|warn    Exit 4 if any finding meets or exceeds severity\n\
                \x20 --json                  Emit canonical schema v1 JSON envelope";
    if let Some(code) = maybe_help(args, "shader-audit", help) {
        return Ok(code);
    }
    let mut opts = ShaderAuditOptions::default();
    let mut targets = Vec::new();
    let mut json = false;
    let mut fail_on = None;
    let mut cur = ArgCursor::new(args);
    while let Some(a) = cur.next() {
        match a {
            "--deep" | "--check-native" => opts.deep = true,
            "--profile" => {
                let raw = cur.next_or_err("--profile requires strict|compat|both")?;
                opts.profile = AuditProfile::parse(raw)
                    .ok_or_else(|| usage_err(format!("invalid --profile {raw:?}")))?;
                opts.deep = true;
            }
            "--compile-msl" => {
                opts.deep = true;
                opts.compile_msl = true;
            }
            "--embedded" => opts.embedded = true,
            "--jobs" => opts.jobs = parse_usize(cur.next_or_err("--jobs requires N")?, "--jobs")?,
            "--max-samples" => {
                opts.max_samples =
                    parse_usize(cur.next_or_err("--max-samples requires N")?, "--max-samples")?;
            }
            "--fail-on" => fail_on = Some(parse_fail_on(cur.next_or_err("--fail-on requires LEVEL")?)?),
            "--json" => json = true,
            s if s.starts_with('-') => return Err(usage_err(format!("unknown flag {s:?}"))),
            p => targets.push(PathBuf::from(p)),
        }
    }
    if targets.is_empty() {
        return Err(usage_err("shader-audit requires at least one file or directory"));
    }
    let rep = audit_shaders(&targets, &opts)?;
    finish("shader-audit", rep, json, fail_on)
}

pub fn cmd_pso_audit(args: &[String]) -> Result<i32> {
    let help = "usage: port-factory pso-audit <MANIFEST_OR_DIR...> [options]\n\
                Inspects portable PSO manifests (records.p2m + blobs/) for integrity, DXR collisions,\n\
                integer-RT blending, dual-source blend, attachment-less passes, and native mesh readiness.\n\
                Options:\n\
                \x20 --verify-blobs          Hash-verify every referenced blob against its XXH128 key\n\
                \x20 --check-native          Run native mesh-shader link preflight on mesh recipes\n\
                \x20 --max-samples N         Max sample labels per finding (default: 8)\n\
                \x20 --fail-on error|warn    Exit 4 if any finding meets or exceeds severity\n\
                \x20 --json                  Emit canonical schema v1 JSON envelope";
    if let Some(code) = maybe_help(args, "pso-audit", help) {
        return Ok(code);
    }
    let mut opts = PsoAuditOptions::default();
    let mut targets = Vec::new();
    let mut json = false;
    let mut fail_on = None;
    let mut cur = ArgCursor::new(args);
    while let Some(a) = cur.next() {
        match a {
            "--verify-blobs" => opts.verify_blobs = true,
            "--check-native" => opts.check_native = true,
            "--max-samples" => {
                opts.max_samples =
                    parse_usize(cur.next_or_err("--max-samples requires N")?, "--max-samples")?;
            }
            "--fail-on" => fail_on = Some(parse_fail_on(cur.next_or_err("--fail-on requires LEVEL")?)?),
            "--json" => json = true,
            s if s.starts_with('-') => return Err(usage_err(format!("unknown flag {s:?}"))),
            p => targets.push(PathBuf::from(p)),
        }
    }
    if targets.is_empty() {
        return Err(usage_err("pso-audit requires at least one PSO manifest path"));
    }
    let rep = audit_pso_manifests(&targets, &opts)?;
    finish("pso-audit", rep, json, fail_on)
}

pub fn cmd_cubin_audit(args: &[String]) -> Result<i32> {
    let help = "usage: port-factory cubin-audit <FILE_OR_DIR...> [options]\n\
                Scans .dll/.exe/.cubin/.fatbin files containing CUDA fatbins (0xBA55ED50) via PTX-to-MSL\n\
                and reports graphics-middleware DLL versions (macOS for translation/compilation).\n\
                Options:\n\
                \x20 --no-compile            Translate PTX to MSL without compiling Metal PSOs\n\
                \x20 --nax auto|0|1|both     Test NAX matmul2d emission disabled, enabled, or both (default: auto)\n\
                \x20 --max-samples N         Max sample labels per finding (default: 8)\n\
                \x20 --fail-on error|warn    Exit 4 if any finding meets or exceeds severity\n\
                \x20 --json                  Emit canonical schema v1 JSON envelope";
    if let Some(code) = maybe_help(args, "cubin-audit", help) {
        return Ok(code);
    }
    let mut opts = CubinAuditOptions::default();
    let mut targets = Vec::new();
    let mut json = false;
    let mut fail_on = None;
    let mut cur = ArgCursor::new(args);
    while let Some(a) = cur.next() {
        match a {
            "--no-compile" => opts.compile = false,
            "--nax" => {
                let raw = cur.next_or_err("--nax requires auto|0|1|both")?;
                opts.nax = NaxMode::parse(raw)
                    .ok_or_else(|| usage_err(format!("invalid --nax {raw:?}")))?;
            }
            "--max-samples" => {
                opts.max_samples =
                    parse_usize(cur.next_or_err("--max-samples requires N")?, "--max-samples")?;
            }
            "--fail-on" => fail_on = Some(parse_fail_on(cur.next_or_err("--fail-on requires LEVEL")?)?),
            "--json" => json = true,
            s if s.starts_with('-') => return Err(usage_err(format!("unknown flag {s:?}"))),
            p => targets.push(PathBuf::from(p)),
        }
    }
    if targets.is_empty() {
        return Err(usage_err("cubin-audit requires at least one file or directory"));
    }
    let rep = audit_cubins(&targets, &opts)?;
    finish("cubin-audit", rep, json, fail_on)
}

pub fn cmd_frame_audit(args: &[String]) -> Result<i32> {
    let help = "usage: port-factory frame-audit <PNG_OR_DIR...> [options]\n\
                Scans 8-bit PNG captures for flickering tiles (across >=2 frames), isolated black tiles,\n\
                uniform/stuck-channel frames, magenta/cyan NaN tiles, and optional A/B diffs.\n\
                Options:\n\
                \x20 --ref PNG_OR_DIR        Compare against reference PNG or directory (PSNR/MAE + tile diff)\n\
                \x20 --tile N                Tile width/height in pixels (default: 64)\n\
                \x20 --flicker-thresh F      Minimum luma swing [0..1] to flag flicker (default: 0.08)\n\
                \x20 --diff-thresh F         Minimum mean channel delta [0..1] for --ref diff (default: 0.08)\n\
                \x20 --max-samples N         Max sample labels per finding (default: 8)\n\
                \x20 --fail-on error|warn    Exit 4 if any finding meets or exceeds severity\n\
                \x20 --json                  Emit canonical schema v1 JSON envelope";
    if let Some(code) = maybe_help(args, "frame-audit", help) {
        return Ok(code);
    }
    let mut opts = FrameAuditOptions::default();
    let mut targets = Vec::new();
    let mut json = false;
    let mut fail_on = None;
    let mut cur = ArgCursor::new(args);
    while let Some(a) = cur.next() {
        match a {
            "--ref" => opts.reference = Some(cur.next_path_or_err("--ref requires PNG_OR_DIR")?),
            "--tile" => {
                opts.tile_size = parse_usize(cur.next_or_err("--tile requires N")?, "--tile")? as u32;
            }
            "--flicker-thresh" => {
                opts.flicker_thresh = parse_f64(
                    cur.next_or_err("--flicker-thresh requires F")?,
                    "--flicker-thresh",
                )?;
            }
            "--diff-thresh" => {
                opts.diff_thresh =
                    parse_f64(cur.next_or_err("--diff-thresh requires F")?, "--diff-thresh")?;
            }
            "--max-samples" => {
                opts.max_samples =
                    parse_usize(cur.next_or_err("--max-samples requires N")?, "--max-samples")?;
            }
            "--fail-on" => fail_on = Some(parse_fail_on(cur.next_or_err("--fail-on requires LEVEL")?)?),
            "--json" => json = true,
            s if s.starts_with('-') => return Err(usage_err(format!("unknown flag {s:?}"))),
            p => targets.push(PathBuf::from(p)),
        }
    }
    if targets.is_empty() {
        return Err(usage_err("frame-audit requires at least one PNG or directory"));
    }
    let rep = audit_frames(&targets, &opts)?;
    finish("frame-audit", rep, json, fail_on)
}

pub fn cmd_graphics_audit(args: &[String]) -> Result<i32> {
    let help = "usage: port-factory graphics-audit <TARGET...> [options]\n\
                Auto-detects and runs every applicable scanner across game directories, shader blobs,\n\
                Tier-1 manifests (records.aw2m), Tier-2 PSO manifests (records.p2m), DLLs/cubins,\n\
                PNG captures, and port-runner boot reports.\n\
                Options:\n\
                \x20 --deep, --check-native  Enable native shader translation & mesh preflight checks\n\
                \x20 --profile strict|compat|both\n\
                \x20                         Translation profile for shader-audit (default: strict)\n\
                \x20 --compile-msl           Also compile translated MSL with MTLDevice (macOS, implies --deep)\n\
                \x20 --embedded              Extract embedded DXBC shaders from .exe/.dll files\n\
                \x20 --verify-blobs          Hash-verify every referenced PSO manifest blob\n\
                \x20 --no-compile            Skip Metal PSO compile during cubin audit\n\
                \x20 --nax auto|0|1|both     NAX matmul2d mode for cubin audit (default: auto)\n\
                \x20 --ref PNG_OR_DIR        Reference PNG/dir for frame-audit A/B diff\n\
                \x20 --report FILE           Also audit a port-runner --report-json file (repeatable)\n\
                \x20 --jobs N                Worker thread count for shader-audit\n\
                \x20 --max-samples N         Max sample labels per finding (default: 8)\n\
                \x20 --fail-on error|warn    Exit 4 if any finding meets or exceeds severity\n\
                \x20 --json                  Emit canonical schema v1 JSON envelope";
    if let Some(code) = maybe_help(args, "graphics-audit", help) {
        return Ok(code);
    }
    let mut opts = UnifiedOptions::default();
    let mut targets = Vec::new();
    let mut json = false;
    let mut fail_on = None;
    let mut cur = ArgCursor::new(args);
    while let Some(a) = cur.next() {
        match a {
            "--deep" | "--check-native" => {
                opts.shaders.deep = true;
                opts.pso.check_native = true;
            }
            "--profile" => {
                let raw = cur.next_or_err("--profile requires strict|compat|both")?;
                opts.shaders.profile = AuditProfile::parse(raw)
                    .ok_or_else(|| usage_err(format!("invalid --profile {raw:?}")))?;
                opts.shaders.deep = true;
            }
            "--compile-msl" => {
                opts.shaders.deep = true;
                opts.shaders.compile_msl = true;
            }
            "--embedded" => opts.shaders.embedded = true,
            "--verify-blobs" => opts.pso.verify_blobs = true,
            "--no-compile" => opts.cubin.compile = false,
            "--nax" => {
                let raw = cur.next_or_err("--nax requires auto|0|1|both")?;
                opts.cubin.nax = NaxMode::parse(raw)
                    .ok_or_else(|| usage_err(format!("invalid --nax {raw:?}")))?;
            }
            "--ref" => opts.frames.reference = Some(cur.next_path_or_err("--ref requires PNG_OR_DIR")?),
            "--report" => opts.reports.push(cur.next_path_or_err("--report requires FILE")?),
            "--jobs" => {
                opts.shaders.jobs = parse_usize(cur.next_or_err("--jobs requires N")?, "--jobs")?;
            }
            "--max-samples" => {
                let n = parse_usize(cur.next_or_err("--max-samples requires N")?, "--max-samples")?;
                opts.shaders.max_samples = n;
                opts.pso.max_samples = n;
                opts.cubin.max_samples = n;
                opts.frames.max_samples = n;
            }
            "--fail-on" => fail_on = Some(parse_fail_on(cur.next_or_err("--fail-on requires LEVEL")?)?),
            "--json" => json = true,
            s if s.starts_with('-') => return Err(usage_err(format!("unknown flag {s:?}"))),
            p => targets.push(PathBuf::from(p)),
        }
    }
    if targets.is_empty() && opts.reports.is_empty() {
        return Err(usage_err("graphics-audit requires at least one target or --report FILE"));
    }
    let rep = audit_all(&targets, &opts)?;
    finish("graphics-audit", rep, json, fail_on)
}
