//! `port-loader`: universal native ARM64 Windows x86-64 PE loader & runtime host
//! (`port-runner`), with optional per-game decompilation target support (`aw2-loader`
//! under `--features aw2`).
//!
//! Maps Windows x86-64 PE executables and DLLs natively on `aarch64-apple-darwin`
//! (or legacy `x86_64` under Rosetta 2). Windows APIs are provided by `win32-rt`;
//! bundled third-party DLLs from the game directory are loaded as PEs and executed via
//! `x86-runtime`'s ARM64/NEON block JIT and persistent `.aot` cache.
#![cfg_attr(test, allow(linker_messages))]

// Inspectable without executing a foreign target or loading an archive.
#[used]
static SDK_SHADER_ABI: &str = dxil_metal::native::SDK_SHADER_ABI;
// A descriptor change requires updating both ends of the SDK contract.
const _: () = assert!(x86_runtime::emu::exec_mem::STATIC_AOT_DESC_VERSION == 6);
#[used]
static SDK_LOADER_ABI: &str = if cfg!(target_os = "macos") {
    "aspf-loader-aot6:macos"
} else if cfg!(target_env = "sim") {
    "aspf-loader-aot6:ios-sim"
} else {
    "aspf-loader-aot6:ios-device"
};

win64_abi::win64_mods! {
    mod builtin_image;
    mod hooks;
    mod live_ctl;
    mod loader;
    mod signals;
    mod symbols;
    mod target;
    mod thunks;
}

mod aot_dylib;
mod boot_report;
pub mod frame_breakdown;
pub mod ios_host;
#[cfg(all(feature = "cli", target_os = "macos"))]
mod pspc;
pub mod run_limits;
mod shader_prewarm;
#[cfg(target_os = "macos")]
mod vulkan_package;

#[derive(Debug)]
struct CliUsageError(String);

impl std::fmt::Display for CliUsageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CliUsageError {}

fn usage_err(msg: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(CliUsageError(msg.into()))
}

fn emit_cli_json_error(code: i32, msg: &str) {
    #[cfg(feature = "cli")]
    {
        let env = port_factory::json_output::JsonEnvelope::error("port-runner", code, msg);
        run_limits::write_json_stdout(&env.to_json_pretty());
    }
    #[cfg(not(feature = "cli"))]
    {
        let escaped = msg.replace('\\', "\\\\").replace('"', "\\\"");
        run_limits::write_json_stdout(&format!(
            "{{\"schema_version\":1,\"command\":\"port-runner\",\"ok\":false,\"exit_code\":{code},\"data\":null,\"error\":\"{escaped}\"}}"
        ));
    }
}

/// Register any compiled-in optional [`x86_runtime::game_plugin::GamePlugin`] implementations.
/// Idempotent (deduplicated by plugin ID).
fn register_builtin_plugins() {
    port_game_profiles::register();
    #[cfg(feature = "aw2-core")]
    aw2_game::register_plugin();
}

fn is_knobs_cli() -> bool {
    for arg in std::env::args().skip(1) {
        if arg == "--" {
            break;
        }
        if arg == "--knobs" {
            return true;
        }
    }
    false
}

fn print_knobs_report(args: &Args) -> anyhow::Result<()> {
    let (manifest, manifest_path) = match args.manifest_path.as_deref() {
        Some(p) => {
            let m = port_manifest::GameManifest::load_file(p)
                .map_err(|e| anyhow::anyhow!("failed to read manifest {}: {e}", p.display()))?;
            (Some(m), Some(p.to_path_buf()))
        }
        None => match target::discover_with_path(None) {
            Some((m, p)) => (Some(m), Some(p)),
            None => (None, None),
        },
    };
    if let Some(m) = &manifest {
        let unknown = port_manifest::knobs::validate_manifest_knobs(&m.knobs);
        if !unknown.is_empty() {
            anyhow::bail!(
                "unknown knob(s) in {} [knobs]: {}",
                manifest_path
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "game.toml".to_string()),
                unknown.join(", ")
            );
        }
    }
    if let Some(mode) = args.upscaler {
        apply_cli_upscaler_env(mode);
    }
    apply_cli_nr_env(args);
    let resolved = port_manifest::knobs::resolve_all_for_manifest(manifest.as_ref())
        .map_err(anyhow::Error::msg)?;
    if args.json {
        let eff_knobs = manifest
            .as_ref()
            .map(port_manifest::knobs::effective_manifest_knobs);
        let aot_hash = port_manifest::knobs::aot_key_hash_with(eff_knobs.as_ref());
        print!(
            "{}",
            port_manifest::knobs::format_json(&resolved, manifest_path.as_deref(), aot_hash)
        );
    } else {
        print!(
            "{}",
            port_manifest::knobs::format_table(&resolved, manifest_path.as_deref())
        );
    }
    Ok(())
}

pub fn run_cli() {
    run_cli_profile(false);
}

/// LC_MAIN for the macOS app packager. The ARM64 objects and libport_loader.a
/// are linked into one executable before signing. No per-game objects enter
/// Cargo's shared target directory or the general-purpose runner.
#[cfg(all(target_os = "macos", target_arch = "aarch64", feature = "cli"))]
#[no_mangle]
pub extern "C" fn port_static_runner_main() -> i32 {
    run_cli_profile(true);
    0
}

fn run_cli_profile(linked_static: bool) {
    boot_report::mark_boot_start();
    let want_json = std::env::args().any(|a| a == "--json");
    let knobs_cli = is_knobs_cli();
    if want_json && !knobs_cli {
        // Reserve original fd 1 exclusively for the `--json` envelope and send
        // guest/host stdout writes to stderr so they can never corrupt JSON stdout.
        run_limits::reserve_json_stdout();
    }
    register_builtin_plugins();
    if knobs_cli {
        let args = match parse_args() {
            Ok(a) => a,
            Err(e) => {
                let code = if e.downcast_ref::<CliUsageError>().is_some() {
                    run_limits::exit_codes::USAGE_ERROR
                } else {
                    run_limits::exit_codes::RUNTIME_ERROR
                };
                let msg = format!("{e:#}");
                if want_json {
                    emit_cli_json_error(code, &msg);
                } else {
                    eprintln!("port-runner: {msg}");
                }
                std::process::exit(code);
            }
        };
        if let Err(e) = print_knobs_report(&args) {
            let msg = format!("{e:#}");
            if want_json {
                emit_cli_json_error(run_limits::exit_codes::RUNTIME_ERROR, &msg);
            } else {
                eprintln!("port-runner: {msg}");
            }
            std::process::exit(run_limits::exit_codes::RUNTIME_ERROR);
        }
        return;
    }
    init_boot_log();
    if let Err(e) = parse_args().and_then(|args| run_with_args(args, false, linked_static)) {
        let code = if e.downcast_ref::<CliUsageError>().is_some() {
            run_limits::exit_codes::USAGE_ERROR
        } else {
            run_limits::exit_codes::RUNTIME_ERROR
        };
        let msg = format!("{e:#}");
        boot_report::write_report_with_override(Some(("startup_error", &msg)), Some(code as u32));
        boot_log_line(&format!("port-runner fatal startup error (exit {code}): {msg}"));
        if want_json {
            emit_cli_json_error(code, &msg);
        } else {
            let full = format!("port-runner fatal startup error: {msg}");
            eprintln!("{full}");
            write_last_crash(&full);
            show_startup_error_alert(&full);
        }
        std::process::exit(code);
    }
}

struct Args {
    manifest_path: Option<std::path::PathBuf>,
    game_dir: std::path::PathBuf,
    exe: String,
    pe_path: Option<std::path::PathBuf>,
    drive_c_dir: Option<std::path::PathBuf>,
    extra_mounts: Vec<String>,
    trace: bool,
    no_run: bool,
    json: bool,
    timeout_secs: Option<f64>,
    max_frames: Option<u64>,
    no_avx: bool,
    no_builtin_overrides: bool,
    no_game_hooks: bool,
    ops_report: bool,
    list_exports: bool,
    call_export: Option<String>,
    prewarm_aot: bool,
    prewarm_shaders: bool,
    pso_manifest_dirs: Vec<std::path::PathBuf>,
    verify_pso_cache: bool,
    #[cfg(target_os = "macos")]
    verify_vulkan_package: bool,
    #[cfg(target_os = "macos")]
    required_vulkan_package: Option<String>,
    prewarm_jobs: Option<usize>,
    emit_static_o: Option<std::path::PathBuf>,
    aot_to_o: Option<std::path::PathBuf>,
    out_path: Option<std::path::PathBuf>,
    static_platform: String,
    static_exe_base: Option<usize>,
    aot_max_funcs: usize,
    aot_dir: Option<std::path::PathBuf>,
    aot_pcmap: bool,
    audio_harness: bool,
    diff_test: bool,
    report_json: Option<std::path::PathBuf>,
    frame_breakdown: Option<std::path::PathBuf>,
    frame_breakdown_range: Option<frame_breakdown::FrameRange>,
    frame_breakdown_pc_hz: Option<u64>,
    fail_on_unimpl_op: Option<bool>,
    upscaler: Option<port_manifest::UpscalerMode>,
    nr: bool,
    nr_model: Option<std::path::PathBuf>,
    dlss: Option<String>,
    dlss_dll: Option<std::path::PathBuf>,
    dlss45: bool,
    dlss45_dll: Option<std::path::PathBuf>,
    dlss45_preset: Option<String>,
    dlss45_precision: Option<String>,
    dlssd: Option<String>,
    dlssd_dll: Option<std::path::PathBuf>,
    dlssg: bool,
    dlssg_dll: Option<std::path::PathBuf>,
    dlssg_multiplier: Option<u32>,
    knobs: bool,
    game_args: Vec<String>,
    explicit_game_dir: bool,
    explicit_exe: bool,
}

fn usage() -> ! {
    eprintln!(
        "usage: port-runner [--manifest FILE] [--game-dir DIR] [--exe NAME] [--pe PATH] [--drive-c DIR] [--mount WIN=HOST] [--upscaler MODE] [--nr] [--nr-model DIR] [--dlss MODE] [--dlss-dll FILE] [--dlss45] [--dlss45-dll FILE] [--dlss45-preset MODE] [--dlss45-precision MODE] [--dlssd MODE] [--dlssd-dll FILE] [--dlssg] [--dlssg-dll FILE] [--dlssg-multiplier N] [--knobs [--json]] [--prewarm-aot] [--prewarm-shaders] [--aot-max-funcs N] [--aot-dir DIR] [--trace] [--no-run] [--json] [--report-json PATH] [--timeout-secs SECS] [--max-frames N] [--ops-report] [--list-exports] [--call-export SYM] [--no-builtin-overrides] [--no-game-hooks] [--no-avx] [--fail-on-unimpl-op | --no-fail-on-unimpl-op] [--audio-harness] [--diff-test] [-- ARGS...]\n\
         \n\
           --manifest FILE         declarative game.toml manifest (default: auto-discover ../Resources/game.toml or $PORT_MANIFEST)\n\
           --game-dir DIR          game/library directory (default: bundled ../Resources/Game, $PORT_GAME_DIR / $AW2_GAME_DIR, or current dir)\n\
           --exe NAME              executable or DLL inside the game dir\n\
           --pe PATH               direct path to any Windows x86-64 .exe or .dll file\n\
           --drive-c DIR           custom Windows C:\\ prefix directory (default: $TRANSLATOR_HOME / $AW2_DRIVE_C)\n\
           --mount WIN=HOST        mount a Windows drive or folder to a host directory (repeatable, or $PORT_MOUNTS / $AW2_MOUNTS)\n\
                                   use removable:R:\\=HOST for a removable guest drive\n\
           --upscaler MODE         MetalFX upscaler mode: temporal (default), spatial (no temporal AA), or off (bilinear / 1:1 blit; $PORT_UPSCALER)\n\
           --nr                    enable opt-in post-upscale OpenDLSS-NR neural rendering ($PORT_NR=1; requires --nr-model / $PORT_NR_MODEL)\n\
           --nr-model DIR          OpenDLSS-NR model directory containing manifest.json and model/ stages ($PORT_NR_MODEL; implies --nr)\n\
           --dlss MODE             DLSS Super Resolution backend: auto (default, discovers nvngx_dlss.dll), 1 (force DLL), or 0 (MetalFX; $PORT_DLSS)\n\
           --dlss-dll FILE         path to NVIDIA's nvngx_dlss.dll for any supported DLSS version ($PORT_DLSS_DLL; implies --dlss 1)\n\
           --dlss45                globally enable native Metal DLSS 4.5 (rrlite M/L) Super Resolution ($PORT_DLSS45=1; auto-discovers 310.7+ DLL)\n\
           --dlss45-dll FILE       path to NVIDIA's nvngx_dlss.dll 310.7+ / 310.9.16 ($PORT_DLSS45_DLL; implies --dlss45)\n\
           --dlss45-preset MODE    DLSS 4.5 preset: auto (default), M, or L ($PORT_DLSS45_PRESET)\n\
           --dlss45-precision MODE DLSS 4.5 precision: auto (default), fast, half, or exact ($PORT_DLSS45_PRECISION)\n\
           --dlssd MODE            DLSS Ray Reconstruction backend: auto (default, discovers nvngx_dlssd.dll), 1 (force DLL), or 0 (MetalFX; $PORT_DLSSD)\n\
           --dlssd-dll FILE        path to NVIDIA's nvngx_dlssd.dll for real DLSS Ray Reconstruction ($PORT_DLSSD_DLL; implies --dlssd 1)\n\
           --dlssg                 force real nvngx_dlssg.dll (310.x, 2x-4x MFG) via PTX-to-MSL cubin compute ($PORT_DLSSG=1; default auto)\n\
           --dlssg-dll FILE        path to NVIDIA's nvngx_dlssg.dll 310.x ($PORT_DLSSG_DLL; implies --dlssg)\n\
           --dlssg-multiplier N    override DLSS-G multiplier: 2, 3, or 4 ($PORT_DLSSG_MULTIPLIER)\n\
           --knobs                 list all registered runtime knobs with effective values and provenance, then exit\n\
           --prewarm-aot           offline-precompile relocatable ARM64 .aot block caches for all mapped PEs and exit\n\
           --prewarm-shaders       precompile recorded Tier-1 shaders & Metal 4 PSOs for this GPU/OS build and exit\n\
           --pso-manifest DIR      explicit portable PSO manifest directory (records.p2m + blobs/) for prewarm/verify\n\
           --verify-pso-cache      validate 100% archive-only cache hits on a fresh PipelineCache (exit 4 on miss)\n\
           --verify-vulkan-package verify the macOS app's pinned driver and open every Vulkan Metal entry, then exit\n\
           --prewarm-jobs N        worker thread count for --prewarm-shaders / --verify-pso-cache\n\
           --emit-static-o DIR     offline-compile all mapped PEs into signed-ready ARM64 Mach-O .aot.o objects in DIR and exit\n\
           --aot-to-o FILE.aot     convert an existing v5 .aot cache file into an ARM64 Mach-O .o (use with --out FILE.o)\n\
           --out PATH              output path for --aot-to-o\n\
           --static-platform PLAT  Mach-O platform for --emit-static-o / --aot-to-o: ios (default), ios-sim, macos\n\
           --static-exe-base HEX   macOS object build: exact 64 KiB-aligned EXE base, pack movable DLLs after high EXEs\n\
           --aot-max-funcs N       cap discovered PE function roots per module during --prewarm-aot (0 = all)\n\
           --aot-dir DIR           override AOT block-cache directory ($PORT_AOT_DIR / $AW2_DLL_AOT_DIR)\n\
           --aot-pcmap             emit separate opt-in .pcmap sidecar files mapping native AOT PCs to guest ops ($PORT_AOT_PCMAP=1)\n\
           --ops-report            analyze target PE against the x86-64 -> ARM64 ops database\n\
           --list-exports          list exported functions of the target PE and exit\n\
           --call-export SYM       initialize target DLL/EXE and invoke export SYM (or #ORD) with optional integer/string args after `--`\n\
           --no-builtin-overrides  load real PE DLLs from directory instead of builtin overrides ($PORT_BUILTIN_OVERRIDES=0)\n\
           --no-game-hooks         disable optional compiled-in game plugin hooks/replacements (alias: --no-aw2-hooks)\n\
           --trace                 log every call through an import (target `trace`)\n\
           --no-run                map + resolve only; report unresolved imports and exit (exit 3 if unresolved > 0)\n\
           --json                  emit stable schema v1 JSON envelope on stdout\n\
           --report-json PATH      write one structured JSON boot report on exit (or $PORT_REPORT_JSON)\n\
           --frame-breakdown PATH  write per-frame CPU/JIT/bridge/GPU-pass/Present breakdown JSON + summary (or $PORT_FRAME_BREAKDOWN)\n\
           --frame-breakdown-range START..END\n\
                                   optional 1-based frame capture window for --frame-breakdown (or $PORT_FRAME_BREAKDOWN_RANGE)\n\
           --frame-breakdown-pc-hz HZ\n\
                                   optional frame-correlated CPU PC sampling rate in Hz during --frame-breakdown (or $PORT_FRAME_BREAKDOWN_PC_HZ)\n\
           --timeout-secs SECS     terminate live run after SECS seconds with exit code 124 (positive float/int)\n\
           --max-frames N          stop live run cleanly (exit 0) after N presented frames (>= 1)\n\
           --no-avx                do not re-exec with ROSETTA_ADVERTISE_AVX=1\n\
           --fail-on-unimpl-op     abort with exit code {} on unimplemented x86-64 instructions (default on for CLI bring-up runs; $PORT_FAIL_ON_UNIMPL_OP=1)\n\
           --no-fail-on-unimpl-op  log unimplemented x86-64 instructions and continue as no-op ($PORT_FAIL_ON_UNIMPL_OP=0)\n\
           --audio-harness         enable plugin audio test harness when supported by the active game plugin\n\
           --diff-test             run differential tests (original vs Rust) and exit (exit 4 on failure)\n\
         \n\
         Env vars: PORT_AOT_DIR, PORT_BUILTIN_OVERRIDES, PORT_FAIL_ON_UNIMPL_OP, PORT_HEADLESS, PORT_SYMBOLS, PORT_AOT_DYLIB (legacy AW2_* aliases supported)\n\
         Logging:  RUST_LOG (default `info`), e.g. RUST_LOG=info,stub=warn,trace=info",
        x86_runtime::emu::EXIT_UNIMPL_OP
    );
    std::process::exit(run_limits::exit_codes::USAGE_ERROR);
}

fn default_game_dir() -> std::path::PathBuf {
    if let Some(p) = std::env::var_os("PORT_GAME_DIR")
        .or_else(|| std::env::var_os("AW2_GAME_DIR"))
        .filter(|p| !p.is_empty())
    {
        return p.into();
    }
    if let Some(bundled) = target::bundled_game_dir() {
        return bundled;
    }
    std::path::PathBuf::from(".")
}

fn env_audio_harness() -> bool {
    std::env::var_os("PORT_AUDIO_HARNESS")
        .or_else(|| std::env::var_os("AW2_AUDIO_HARNESS"))
        .is_some_and(|v| v == "1")
}

fn parse_args() -> anyhow::Result<Args> {
    try_parse_args_from(std::env::args().skip(1))
}

#[cfg_attr(not(test), allow(dead_code))]
fn parse_args_from<I: IntoIterator<Item = String>>(iter: I) -> Args {
    try_parse_args_from(iter).unwrap_or_else(|e| {
        eprintln!("{e}");
        usage()
    })
}

fn try_parse_args_from<I: IntoIterator<Item = String>>(iter: I) -> anyhow::Result<Args> {
    let mut a = Args {
        manifest_path: None,
        game_dir: default_game_dir(),
        exe: x86_runtime::game_plugin::primary_default_exe()
            .unwrap_or_default()
            .to_string(),
        pe_path: None,
        drive_c_dir: None,
        extra_mounts: Vec::new(),
        trace: false,
        no_run: false,
        json: false,
        timeout_secs: None,
        max_frames: None,
        no_avx: false,
        no_builtin_overrides: false,
        no_game_hooks: false,
        ops_report: false,
        list_exports: false,
        call_export: None,
        prewarm_aot: false,
        prewarm_shaders: false,
        pso_manifest_dirs: Vec::new(),
        verify_pso_cache: false,
        #[cfg(target_os = "macos")]
        verify_vulkan_package: false,
        #[cfg(target_os = "macos")]
        required_vulkan_package: None,
        prewarm_jobs: None,
        emit_static_o: None,
        aot_to_o: None,
        out_path: None,
        static_platform: "ios".into(),
        static_exe_base: None,
        aot_max_funcs: 0,
        aot_dir: None,
        aot_pcmap: false,
        audio_harness: env_audio_harness(),
        diff_test: false,
        report_json: std::env::var_os("PORT_REPORT_JSON")
            .filter(|v| !v.is_empty())
            .map(std::path::PathBuf::from),
        frame_breakdown: None,
        frame_breakdown_range: None,
        frame_breakdown_pc_hz: None,
        fail_on_unimpl_op: None,
        upscaler: None,
        nr: false,
        nr_model: None,
        dlss: None,
        dlss_dll: None,
        dlss45: false,
        dlss45_dll: None,
        dlss45_preset: None,
        dlss45_precision: None,
        dlssd: None,
        dlssd_dll: None,
        dlssg: false,
        dlssg_dll: None,
        dlssg_multiplier: None,
        knobs: false,
        game_args: Vec::new(),
        explicit_game_dir: false,
        explicit_exe: false,
    };
    let mut it = iter.into_iter().peekable();
    // `cargo runner -- ...` / `cargo loader -- ...` passes a leading `--` through; ignore it.
    if it.peek().is_some_and(|s| s == "--") {
        it.next();
    }
    let next_val = |it: &mut std::iter::Peekable<_>, flag: &str| -> anyhow::Result<String> {
        it.next()
            .ok_or_else(|| usage_err(format!("{flag} requires a value")))
    };
    while let Some(s) = it.next() {
        match s.as_str() {
            "--manifest" => {
                a.manifest_path = Some(std::path::PathBuf::from(next_val(&mut it, "--manifest")?));
            }
            "--game-dir" => {
                a.game_dir = next_val(&mut it, "--game-dir")?.into();
                a.explicit_game_dir = true;
            }
            "--exe" => {
                a.exe = next_val(&mut it, "--exe")?;
                a.explicit_exe = true;
            }
            "--pe" => {
                let p = std::path::PathBuf::from(next_val(&mut it, "--pe")?);
                if !a.explicit_game_dir {
                    if let Some(parent) = p.parent().filter(|d| !d.as_os_str().is_empty()) {
                        a.game_dir = parent.to_path_buf();
                    } else {
                        a.game_dir = std::path::PathBuf::from(".");
                    }
                }
                if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                    a.exe = name.to_string();
                    a.explicit_exe = true;
                }
                a.pe_path = Some(p);
            }
            "--drive-c" => {
                a.drive_c_dir = Some(std::path::PathBuf::from(next_val(&mut it, "--drive-c")?));
            }
            "--mount" => {
                a.extra_mounts.push(next_val(&mut it, "--mount")?);
            }
            "--prewarm-aot" => a.prewarm_aot = true,
            "--prewarm-shaders" => a.prewarm_shaders = true,
            "--pso-manifest" => {
                a.pso_manifest_dirs
                    .push(std::path::PathBuf::from(next_val(&mut it, "--pso-manifest")?));
            }
            "--verify-pso-cache" => a.verify_pso_cache = true,
            #[cfg(target_os = "macos")]
            "--verify-vulkan-package" => a.verify_vulkan_package = true,
            #[cfg(target_os = "macos")]
            "--require-vulkan-package" => {
                let id = next_val(&mut it, "--require-vulkan-package")?;
                if a.required_vulkan_package.replace(id).is_some() {
                    return Err(usage_err("duplicate --require-vulkan-package"));
                }
            }
            "--prewarm-jobs" | "--jobs" => {
                let raw = next_val(&mut it, "--prewarm-jobs")?;
                let n: usize = raw
                    .parse()
                    .map_err(|_| usage_err(format!("invalid --prewarm-jobs value {raw:?}")))?;
                if n == 0 {
                    return Err(usage_err("--prewarm-jobs must be >= 1"));
                }
                a.prewarm_jobs = Some(n);
            }
            "--emit-static-o" => {
                a.emit_static_o = Some(std::path::PathBuf::from(next_val(&mut it, "--emit-static-o")?));
            }
            "--aot-to-o" => {
                a.aot_to_o = Some(std::path::PathBuf::from(next_val(&mut it, "--aot-to-o")?));
            }
            "--out" => {
                a.out_path = Some(std::path::PathBuf::from(next_val(&mut it, "--out")?));
            }
            "--static-platform" => {
                a.static_platform = next_val(&mut it, "--static-platform")?;
            }
            "--static-exe-base" => {
                let raw = next_val(&mut it, "--static-exe-base")?;
                let base = raw.strip_prefix("0x")
                    .filter(|s| s.bytes().all(|b| b.is_ascii_hexdigit()))
                    .and_then(|s| usize::from_str_radix(s, 16).ok())
                    .filter(|&b| (1usize << 32..1usize << 47).contains(&b) && b & 0xffff == 0)
                    .ok_or_else(|| usage_err("--static-exe-base expects a 64 KiB-aligned 0x address in [4 GiB, 128 TiB)"))?;
                if a.static_exe_base.replace(base).is_some() {
                    return Err(usage_err("duplicate --static-exe-base"));
                }
            }
            "--aot-max-funcs" => {
                let raw = next_val(&mut it, "--aot-max-funcs")?;
                a.aot_max_funcs = raw
                    .parse()
                    .map_err(|_| usage_err(format!("invalid --aot-max-funcs value {raw:?}")))?;
            }
            "--aot-dir" => {
                a.aot_dir = Some(std::path::PathBuf::from(next_val(&mut it, "--aot-dir")?));
            }
            "--aot-pcmap" => a.aot_pcmap = true,
            "--trace" => a.trace = true,
            "--no-run" => a.no_run = true,
            "--report-json" => {
                a.report_json = Some(std::path::PathBuf::from(next_val(&mut it, "--report-json")?));
            }
            "--frame-breakdown" => {
                a.frame_breakdown = Some(std::path::PathBuf::from(next_val(
                    &mut it,
                    "--frame-breakdown",
                )?));
            }
            "--frame-breakdown-range" => {
                let raw = next_val(&mut it, "--frame-breakdown-range")?;
                a.frame_breakdown_range = Some(
                    frame_breakdown::FrameRange::parse(&raw).map_err(usage_err)?,
                );
            }
            "--frame-breakdown-pc-hz" => {
                let raw = next_val(&mut it, "--frame-breakdown-pc-hz")?;
                let hz: u64 = raw.parse().map_err(|_| {
                    usage_err(format!("invalid --frame-breakdown-pc-hz value {raw:?}"))
                })?;
                a.frame_breakdown_pc_hz = Some(hz);
            }
            "--json" => a.json = true,
            "--timeout-secs" => {
                let raw = next_val(&mut it, "--timeout-secs")?;
                let secs: f64 = raw
                    .parse()
                    .map_err(|_| usage_err(format!("invalid --timeout-secs value {raw:?}")))?;
                if !secs.is_finite() || secs <= 0.0 {
                    return Err(usage_err(format!(
                        "--timeout-secs must be a positive finite number, got {raw:?}"
                    )));
                }
                a.timeout_secs = Some(secs);
            }
            "--max-frames" => {
                let raw = next_val(&mut it, "--max-frames")?;
                let n: u64 = raw
                    .parse()
                    .map_err(|_| usage_err(format!("invalid --max-frames value {raw:?}")))?;
                if n == 0 {
                    return Err(usage_err("--max-frames must be >= 1"));
                }
                a.max_frames = Some(n);
            }
            "--no-avx" => a.no_avx = true,
            "--no-builtin-overrides" => a.no_builtin_overrides = true,
            "--no-game-hooks" | "--no-aw2-hooks" => a.no_game_hooks = true,
            "--ops-report" => a.ops_report = true,
            "--list-exports" => a.list_exports = true,
            "--call-export" => a.call_export = Some(next_val(&mut it, "--call-export")?),
            "--audio-harness" => a.audio_harness = true,
            "--diff-test" => a.diff_test = true,
            "--fail-on-unimpl-op" => a.fail_on_unimpl_op = Some(true),
            "--no-fail-on-unimpl-op" => a.fail_on_unimpl_op = Some(false),
            "--upscaler" => {
                let raw = next_val(&mut it, "--upscaler")?;
                let mode = port_manifest::UpscalerMode::parse(&raw).ok_or_else(|| {
                    usage_err(format!(
                        "invalid --upscaler value {raw:?} (expected temporal, spatial, or off)"
                    ))
                })?;
                a.upscaler = Some(mode);
            }
            "--nr" => a.nr = true,
            "--nr-model" => {
                let raw = next_val(&mut it, "--nr-model")?;
                a.nr = true;
                a.nr_model = Some(std::path::PathBuf::from(raw));
            }
            "--dlss" => {
                let raw = next_val(&mut it, "--dlss")?;
                let norm = match raw.trim().to_ascii_lowercase().as_str() {
                    "auto" => "auto",
                    "1" | "on" | "true" => "1",
                    "0" | "off" | "false" => "0",
                    _ => {
                        return Err(anyhow::anyhow!(
                            "invalid --dlss value {raw:?} (expected auto, 1, or 0)"
                        ));
                    }
                };
                a.dlss = Some(norm.to_string());
            }
            "--dlss-dll" => {
                let raw = next_val(&mut it, "--dlss-dll")?;
                a.dlss = Some("1".to_string());
                a.dlss_dll = Some(std::path::PathBuf::from(raw));
            }
            "--dlssd" => {
                let raw = next_val(&mut it, "--dlssd")?;
                let norm = match raw.trim().to_ascii_lowercase().as_str() {
                    "auto" => "auto",
                    "1" | "on" | "true" => "1",
                    "0" | "off" | "false" => "0",
                    _ => {
                        return Err(anyhow::anyhow!(
                            "invalid --dlssd value {raw:?} (expected auto, 1, or 0)"
                        ));
                    }
                };
                a.dlssd = Some(norm.to_string());
            }
            "--dlssd-dll" => {
                let raw = next_val(&mut it, "--dlssd-dll")?;
                a.dlssd = Some("1".to_string());
                a.dlssd_dll = Some(std::path::PathBuf::from(raw));
            }
            "--dlss45" => a.dlss45 = true,
            "--dlss45-dll" => {
                let raw = next_val(&mut it, "--dlss45-dll")?;
                a.dlss45 = true;
                a.dlss45_dll = Some(std::path::PathBuf::from(raw));
            }
            "--dlss45-preset" => {
                let raw = next_val(&mut it, "--dlss45-preset")?;
                let norm = match raw.trim().to_ascii_lowercase().as_str() {
                    "auto" => "auto",
                    "m" | "13" => "M",
                    "l" | "12" => "L",
                    _ => {
                        return Err(anyhow::anyhow!(
                            "invalid --dlss45-preset value {raw:?} (expected auto, M, or L)"
                        ));
                    }
                };
                a.dlss45_preset = Some(norm.to_string());
            }
            "--dlss45-precision" => {
                let raw = next_val(&mut it, "--dlss45-precision")?;
                let norm = match raw.trim().to_ascii_lowercase().as_str() {
                    "auto" => "auto",
                    "fast" | "fp8" => "fast",
                    "half" | "fp16" => "half",
                    "exact" | "ref" => "exact",
                    _ => {
                        return Err(anyhow::anyhow!(
                            "invalid --dlss45-precision value {raw:?} (expected auto, fast, half, or exact)"
                        ));
                    }
                };
                a.dlss45_precision = Some(norm.to_string());
            }
            "--dlssg" => a.dlssg = true,
            "--dlssg-dll" => {
                let raw = next_val(&mut it, "--dlssg-dll")?;
                a.dlssg = true;
                a.dlssg_dll = Some(std::path::PathBuf::from(raw));
            }
            "--dlssg-multiplier" => {
                let raw = next_val(&mut it, "--dlssg-multiplier")?;
                let mult: u32 = raw.trim().parse().map_err(|_| {
                    anyhow::anyhow!("invalid --dlssg-multiplier value {raw:?} (expected 2, 3, or 4)")
                })?;
                if !matches!(mult, 2 | 3 | 4) {
                    return Err(anyhow::anyhow!(
                        "invalid --dlssg-multiplier value {mult} (expected 2, 3, or 4)"
                    ));
                }
                a.dlssg = true;
                a.dlssg_multiplier = Some(mult);
            }
            "--knobs" => a.knobs = true,
            "--" => {
                a.game_args.extend(it.by_ref());
            }
            "-h" | "--help" => usage(),
            s if s.starts_with("-psn_") => {}
            "-NSDocumentRevisionsDebugMode" => {
                let _ = it.next();
            }
            other => {
                return Err(usage_err(format!("unknown argument {other:?}")));
            }
        }
    }
    if a.static_exe_base.is_some()
        && (a.emit_static_o.is_none() || a.aot_to_o.is_some()
            || !matches!(a.static_platform.trim().to_ascii_lowercase().as_str(), "macos" | "darwin" | "osx"))
    {
        return Err(usage_err("--static-exe-base requires --emit-static-o with --static-platform macos"));
    }
    #[cfg(target_os = "macos")]
    if a.verify_vulkan_package
        && (a.knobs
            || a.prewarm_shaders
            || a.verify_pso_cache
            || a.prewarm_aot
            || a.aot_to_o.is_some()
            || a.emit_static_o.is_some())
    {
        return Err(usage_err(
            "run --verify-vulkan-package separately from other preparation or verification",
        ));
    }
    Ok(a)
}

/// Rosetta only advertises AVX/AVX2/FMA/BMI in CPUID when this variable is
/// set at process start, so re-exec ourselves with it. Also probes the target
/// EXE's preferred base window `(probe_base, probe_size)` when deterministic
/// placement is requested (lifted shards, offline AOT prewarming, or matching
/// `.aot` caches), retrying ASLR if macOS placed host mappings there.
fn ensure_avx_env(args: &Args, probe_window: Option<(usize, usize)>) -> Option<loader::ImageReservation> {
    let mut reserved = None;
    let no_retry = std::env::var("PORT_NO_BASE_RETRY").is_ok_and(|v| v == "1");
    if let (false, Some((probe_base, probe_size))) = (no_retry, probe_window) {
        if (0x1_0000_0000..0x1_7F00_0000).contains(&probe_base)
            && probe_size > 0
            && probe_base.checked_add(probe_size).is_some_and(|e| e <= 0x1_7F00_0000)
        {
            // Hold the address across logger, process, and builtin setup.
            // An unmap followed by a second mmap races ordinary allocations.
            let actual = match loader::ImageReservation::try_reserve(probe_base, probe_size) {
                Ok(slot) => {
                    reserved = Some(slot);
                    probe_base
                }
                Err(actual) => actual,
            };
            let tries: u32 = std::env::var("AW2_ASLR_RETRY")
                .or_else(|_| std::env::var("PORT_ASLR_RETRY"))
                .ok()
                .and_then(|s| s.parse().ok())
                .unwrap_or(0);
            boot_log_line(&format!(
                "mmap probe for 0x{probe_base:x}+0x{probe_size:x} returned 0x{:x} (AW2_ASLR_RETRY={tries})",
                actual
            ));
            if actual != probe_base {
                if tries < 16 {
                    if let Ok(exe) = std::env::current_exe() {
                        boot_log_line(&format!(
                            "0x{probe_base:x}+0x{probe_size:x} occupied (got 0x{:x}), re-execing ({}/16): {}",
                            actual,
                            tries + 1,
                            exe.display()
                        ));
                        use std::os::unix::process::CommandExt;
                        let err = std::process::Command::new(exe)
                            .args(std::env::args_os().skip(1))
                            .env("AW2_ASLR_RETRY", (tries + 1).to_string())
                            .env("PORT_ASLR_RETRY", (tries + 1).to_string())
                            .exec();
                        boot_log_line(&format!("re-exec with AW2_ASLR_RETRY failed: {err}"));
                    }
                } else {
                    boot_log_line(&format!(
                        "warning: 0x{probe_base:x}+0x{probe_size:x} still occupied after 16 ASLR retries; continuing with relocated base"
                    ));
                }
            }
        } else if probe_base >= 0x1_7F00_0000
            && probe_base.checked_add(probe_size).is_some_and(|end| end <= 1 << 47)
        {
            // A macOS layout above the usual low guest window doesn't
            // compete with the main Mach-O slide. Do not retry host ASLR.
            reserved = loader::ImageReservation::try_reserve(probe_base, probe_size).ok();
        }
    }
    #[cfg(target_arch = "x86_64")]
    {
        use std::os::unix::process::CommandExt;
        if args.no_avx || std::env::var_os("ROSETTA_ADVERTISE_AVX").is_some() {
            return reserved;
        }
        let exe = match std::env::current_exe() {
            Ok(e) => e,
            Err(_) => return reserved,
        };
        boot_log_line("re-execing x86_64 binary with ROSETTA_ADVERTISE_AVX=1");
        let err = std::process::Command::new(exe).args(std::env::args_os().skip(1)).env("ROSETTA_ADVERTISE_AVX", "1").exec();
        eprintln!("warning: re-exec with ROSETTA_ADVERTISE_AVX=1 failed: {err}");
    }
    #[cfg(not(target_arch = "x86_64"))]
    let _ = args;
    reserved
}

fn translated() -> bool {
    let mut v: libc::c_int = 0;
    let mut sz = std::mem::size_of::<libc::c_int>();
    let name = std::ffi::CString::new("sysctl.proc_translated").unwrap();
    unsafe { libc::sysctlbyname(name.as_ptr(), &mut v as *mut _ as *mut libc::c_void, &mut sz, std::ptr::null_mut(), 0) == 0 && v == 1 }
}

fn guest_launch_paths(
    root: &std::path::Path,
    exe: &std::path::Path,
    win_root: &str,
    working_dir: Option<&str>,
) -> anyhow::Result<(String, String)> {
    let relative = exe
        .strip_prefix(root)
        .unwrap_or_else(|_| std::path::Path::new(exe.file_name().unwrap_or_default()));
    let cwd = working_dir
        .map(|s| s.replace('\\', "/"))
        .unwrap_or_else(|| {
            relative
                .parent()
                .unwrap_or(std::path::Path::new(""))
                .to_string_lossy()
                .into_owned()
        });
    anyhow::ensure!(
        !cwd.contains(':') && !cwd.starts_with('/') && !cwd.split('/').any(|s| s == ".."),
        "working_dir must be relative to the game directory"
    );
    let dir = root.join(&cwd);
    anyhow::ensure!(
        dir.is_dir() && dir.canonicalize()?.starts_with(root.canonicalize()?),
        "working_dir must exist inside the game directory: {cwd}"
    );
    let win_path = |path: &std::path::Path| {
        let mut out = win_root.trim_end_matches('\\').to_owned();
        for name in path
            .components()
            .filter(|c| matches!(c, std::path::Component::Normal(_)))
        {
            out.push('\\');
            out.push_str(&name.as_os_str().to_string_lossy());
        }
        out
    };
    Ok((win_path(relative), win_path(cwd.as_ref())))
}

fn guest_launch_env(manifest: &port_manifest::GameManifest) -> Vec<(String, String)> {
    manifest
        .launch_env
        .iter()
        .filter(|(k, v)| port_manifest::launch_env::safe_env_entry(k, v))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

fn setup_filesystem(game_dir: &std::path::Path, game_win_dir: &str, args: &Args) -> anyhow::Result<std::path::PathBuf> {
    use win32_rt::path;
    let translator_root = path::init_translator_mounts(args.drive_c_dir.as_deref())?;
    path::add_mount(game_win_dir, game_dir);
    if let Ok(env_mounts) = std::env::var("PORT_MOUNTS").or_else(|_| std::env::var("AW2_MOUNTS")) {
        for spec in env_mounts.split(';').filter(|s| !s.trim().is_empty()) {
            let (win, host) = path::add_mount_spec(spec).map_err(|e| anyhow::anyhow!(e))?;
            log::info!("mount {win} -> {}", host.display());
        }
    }
    for spec in &args.extra_mounts {
        let (win, host) = path::add_mount_spec(spec).map_err(|e| anyhow::anyhow!(e))?;
        log::info!("mount {win} -> {}", host.display());
    }
    path::set_cwd(game_win_dir);
    log::info!("Translator root -> {}", translator_root.display());
    log::info!("Z:\\ -> /");
    log::info!("{game_win_dir} -> {}", game_dir.display());
    Ok(translator_root)
}

/// Exe image range for debuggers (tools/debug/lldb_aw2.py reads these).
#[no_mangle]
pub static AW2_EXE_BASE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
#[no_mangle]
pub static AW2_EXE_SIZE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
/// Set to non-zero by the debugger (tools/lldb.sh) to release
/// `AW2_WAIT_DEBUGGER`.
#[no_mangle]
pub static AW2_DEBUGGER_GO: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Debugger hook (tools/lldb.sh): called once the exe and its static
/// imports are mapped and replacement hooks/probes are installed, before any
/// Windows code (DLL init, TLS callbacks, entry point) runs.
///
/// With `AW2_WAIT_DEBUGGER=<seconds>` the loader waits here (polling
/// `AW2_DEBUGGER_GO`, at most that long) so a debugger can attach to the
/// running process and set breakpoints by exe VA. Attaching to a running
/// process is the supported way: launching under lldb wedged Rosetta's
/// oahd once (see tools/README.md, Debugging).
#[no_mangle]
#[inline(never)]
pub extern "C" fn aw2_debug_image_mapped(exe_base: usize, exe_size: usize) {
    use std::sync::atomic::Ordering;
    AW2_EXE_BASE.store(exe_base, Ordering::SeqCst);
    AW2_EXE_SIZE.store(exe_size, Ordering::SeqCst);
    let Some(secs) = std::env::var("PORT_WAIT_DEBUGGER")
        .or_else(|_| std::env::var("AW2_WAIT_DEBUGGER"))
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    else {
        return;
    };
    let pid = std::process::id();
    log::warn!("WAIT_DEBUGGER: waiting up to {secs} s for a debugger: pid {pid} (tools/lldb.sh -p {pid})");
    eprintln!("port-runner: waiting for debugger, pid {pid}");
    let t0 = std::time::Instant::now();
    while AW2_DEBUGGER_GO.load(Ordering::SeqCst) == 0 && t0.elapsed().as_secs() < secs {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    if AW2_DEBUGGER_GO.load(Ordering::SeqCst) == 0 {
        log::warn!("WAIT_DEBUGGER: no debugger after {secs} s, continuing");
    }
}

fn raise_fd_limit() {
    unsafe {
        let mut rl: libc::rlimit = std::mem::zeroed();
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut rl) == 0 {
            let old_cur = rl.rlim_cur;
            let target: libc::rlim_t = 65536;
            let new_cur = if rl.rlim_max == libc::RLIM_INFINITY {
                target.max(old_cur)
            } else {
                target.min(rl.rlim_max).max(old_cur)
            };
            if new_cur > old_cur {
                rl.rlim_cur = new_cur;
                if libc::setrlimit(libc::RLIMIT_NOFILE, &rl) == 0 {
                    log::info!("RLIMIT_NOFILE raised: {old_cur} -> {new_cur} (max={})", rl.rlim_max);
                } else {
                    log::warn!("setrlimit(RLIMIT_NOFILE, {new_cur}) failed: errno={}", *libc::__error());
                }
            } else {
                log::info!("RLIMIT_NOFILE: cur={old_cur} max={}", rl.rlim_max);
            }
        }
    }
}

static BOOT_LOG_PATH: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
static BOOT_LOG_TEE: std::sync::OnceLock<std::sync::Mutex<std::fs::File>> = std::sync::OnceLock::new();

fn log_dir_path_for(dir_name: &str) -> std::path::PathBuf {
    if let Some(d) = std::env::var_os("PORT_LOG_DIR")
        .or_else(|| std::env::var_os("AW2_LOG_DIR"))
        .filter(|s| !s.is_empty())
    {
        return d.into();
    }
    if let Some(home) = std::env::var_os("HOME").map(std::path::PathBuf::from) {
        return home.join("Library/Logs").join(dir_name);
    }
    std::path::PathBuf::from("/tmp").join(dir_name)
}

fn log_dir_path() -> std::path::PathBuf {
    let dir_name = win32_rt::config::app_config().log_dir_name;
    log_dir_path_for(&dir_name)
}

fn sysctl_str(name: &str) -> String {
    let Ok(cname) = std::ffi::CString::new(name) else { return String::new() };
    let mut buf = [0u8; 256];
    let mut sz = buf.len();
    unsafe {
        if libc::sysctlbyname(cname.as_ptr(), buf.as_mut_ptr() as *mut libc::c_void, &mut sz, std::ptr::null_mut(), 0) == 0 && sz > 0 {
            let end = buf[..sz].iter().position(|&b| b == 0).unwrap_or(sz);
            return String::from_utf8_lossy(&buf[..end]).into_owned();
        }
    }
    String::new()
}

pub fn boot_log_line(msg: &str) {
    use std::io::Write;
    let Some(path) = BOOT_LOG_PATH.get() else { return };
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0.0, |d| d.as_secs_f64());
        let _ = writeln!(f, "[{secs:.3} pid={} boot] {msg}", std::process::id());
        let _ = f.flush();
    }
}

fn write_last_crash(msg: &str) {
    let dir = log_dir_path();
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(dir.join("last-crash.txt"), format!("{msg}\n"));
}

fn is_headless_env() -> bool {
    std::env::var("PORT_HEADLESS")
        .or_else(|_| std::env::var("AW2_HEADLESS"))
        .is_ok_and(|v| !v.trim().is_empty() && v.trim() != "0")
}

fn show_startup_error_alert(msg: &str) {
    if cfg!(target_os = "ios")
        || is_headless_env()
        || std::env::args().any(|a| {
            matches!(
                a.as_str(),
                "--no-run"
                    | "--json"
                    | "--timeout-secs"
                    | "--max-frames"
                    | "--diff-test"
                    | "--prewarm-aot"
                    | "--prewarm-shaders"
                    | "--verify-vulkan-package"
                    | "--emit-static-o"
                    | "--aot-to-o"
                    | "--list-exports"
                    | "--ops-report"
                    | "--knobs"
            )
        })
    {
        return;
    }
    let app_name = win32_rt::config::app_config().app_name;
    let log_path = BOOT_LOG_PATH
        .get()
        .cloned()
        .unwrap_or_else(|| log_dir_path().join("port-runner.log"));
    let body = format!(
        "{msg}\n\nLog file:\n{}",
        log_path.display()
    );
    let title = format!("{app_name} Failed to Start");
    win32_rt::macos::bookmarks::show_critical_alert(&title, &body);
}

fn resolve_game_dir_and_exe_with_access(
    args: &Args,
    bookmark_key: &str,
    display_name: &str,
    interactive_gui: bool,
) -> anyhow::Result<(
    std::path::PathBuf,
    std::path::PathBuf,
    Option<win32_rt::macos::bookmarks::SecurityScopedAccess>,
)> {
    let cur_exe = std::env::current_exe().ok();
    let in_app_bundle = cur_exe
        .as_deref()
        .and_then(win32_rt::macos::bookmarks::enclosing_app_bundle)
        .is_some();

    let initial_exe = args
        .pe_path
        .clone()
        .unwrap_or_else(|| args.game_dir.join(&args.exe));
    let initial_dir = if !args.explicit_game_dir {
        if let Some(ref pe) = args.pe_path {
            pe.parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| std::path::Path::new("."))
                .to_path_buf()
        } else {
            args.game_dir.clone()
        }
    } else {
        args.game_dir.clone()
    };

    let finalize_paths = |dir: std::path::PathBuf, exe: std::path::PathBuf| {
        let canon_dir = std::fs::canonicalize(&dir).unwrap_or(dir);
        let canon_exe = std::fs::canonicalize(&exe).unwrap_or(exe);
        (canon_dir, canon_exe)
    };

    // Fast path: target game root and PE live inside the enclosing `.app` bundle.
    let initial_inside_bundle = cur_exe.as_deref().is_some_and(|ce| {
        win32_rt::macos::bookmarks::is_path_inside_enclosing_app_bundle(ce, &initial_dir)
            && win32_rt::macos::bookmarks::is_path_inside_enclosing_app_bundle(ce, &initial_exe)
    });
    let bundled_exe_present = initial_inside_bundle && initial_exe.is_file();
    if bundled_exe_present {
        let (dir, exe) = finalize_paths(initial_dir, initial_exe);
        return Ok((dir, exe, None));
    }

    let translator_root = args
        .drive_c_dir
        .clone()
        .unwrap_or_else(win32_rt::path::default_translator_root);
    let mut active_access: Option<win32_rt::macos::bookmarks::SecurityScopedAccess> = None;
    let mut resolved_dir = initial_dir.clone();
    let mut resolved_exe = initial_exe.clone();

    // When the target PE is not bundled inside the `.app` (external game dir or missing default),
    // try activating a persisted macOS security-scoped bookmark first.
    let wants_bookmark_lookup = !bundled_exe_present
        && (in_app_bundle
            || !resolved_exe.is_file()
            || std::fs::File::open(&resolved_exe).is_err());
    if wants_bookmark_lookup {
        if let Some((bm_dir, guard)) = win32_rt::macos::bookmarks::load_persisted_bookmark(
            &translator_root,
            bookmark_key,
            true,
        ) {
            if args.pe_path.is_some() || args.explicit_game_dir {
                let canon_bm = std::fs::canonicalize(&bm_dir).unwrap_or_else(|_| bm_dir.clone());
                let canon_init_dir =
                    std::fs::canonicalize(&initial_dir).unwrap_or_else(|_| initial_dir.clone());
                let canon_init_exe =
                    std::fs::canonicalize(&initial_exe).unwrap_or_else(|_| initial_exe.clone());
                if canon_init_dir.starts_with(&canon_bm)
                    && canon_init_exe.starts_with(&canon_bm)
                    && initial_exe.is_file()
                {
                    log::info!(
                        "port-runner: activated persisted security-scoped bookmark for {}",
                        guard.path().display()
                    );
                    active_access = Some(guard);
                }
            } else {
                let bm_exe = bm_dir.join(&args.exe);
                if bm_exe.is_file() {
                    resolved_dir = bm_dir;
                    resolved_exe = bm_exe;
                    log::info!(
                        "port-runner: activated persisted security-scoped bookmark for {}",
                        guard.path().display()
                    );
                    active_access = Some(guard);
                }
            }
        }
    }

    let resolved_inside_bundle = cur_exe.as_deref().is_some_and(|ce| {
        win32_rt::macos::bookmarks::is_path_inside_enclosing_app_bundle(ce, &resolved_dir)
    });
    match std::fs::File::open(&resolved_exe) {
        Ok(_) => {
            if in_app_bundle
                && !resolved_inside_bundle
                && active_access.is_none()
                && cfg!(target_os = "macos")
            {
                if let Err(e) = win32_rt::macos::bookmarks::save_persisted_bookmark(
                    &translator_root,
                    bookmark_key,
                    &resolved_dir,
                    true,
                ) {
                    log::debug!(
                        "port-runner: could not persist read-only bookmark for {}: {e}",
                        resolved_dir.display()
                    );
                }
            }
            let (dir, exe) = finalize_paths(resolved_dir, resolved_exe);
            Ok((dir, exe, active_access))
        }
        Err(err) => {
            let needs_user_folder = matches!(
                err.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
            );
            if needs_user_folder
                && interactive_gui
                && cfg!(target_os = "macos")
                && !args.exe.is_empty()
            {
                let prompt_msg = format!(
                    "Select the folder containing {} so {} can access your game files using a scoped macOS folder permission (no Full Disk Access required).",
                    args.exe, display_name
                );
                let panel_title = format!("Locate {display_name} Folder");
                let initial_hint = resolved_dir.is_dir().then_some(resolved_dir.as_path());
                if let Some(chosen) = win32_rt::macos::bookmarks::choose_directory_with_open_panel(
                    &panel_title,
                    &prompt_msg,
                    "Grant Access",
                    initial_hint,
                ) {
                    let chosen_exe = chosen.join(&args.exe);
                    if !chosen_exe.is_file() {
                        anyhow::bail!(
                            "selected folder {} does not contain {}",
                            chosen.display(),
                            args.exe
                        );
                    }
                    let _ = std::fs::File::open(&chosen_exe).map_err(|e| {
                        anyhow::anyhow!(
                            "cannot open {} after folder selection: {e}",
                            chosen_exe.display()
                        )
                    })?;
                    let guard = match win32_rt::macos::bookmarks::save_persisted_bookmark(
                        &translator_root,
                        bookmark_key,
                        &chosen,
                        true,
                    ) {
                        Ok(_) => win32_rt::macos::bookmarks::load_persisted_bookmark(
                            &translator_root,
                            bookmark_key,
                            true,
                        )
                        .map(|(_, g)| g),
                        Err(e) => {
                            log::warn!(
                                "port-runner: could not persist security-scoped bookmark for {}: {e}",
                                chosen.display()
                            );
                            None
                        }
                    };
                    let (dir, exe) = finalize_paths(chosen, chosen_exe);
                    return Ok((dir, exe, guard));
                }
                anyhow::bail!(
                    "game folder selection cancelled (missing or inaccessible {})",
                    resolved_exe.display()
                );
            }
            let (dir, exe) = finalize_paths(resolved_dir, resolved_exe);
            Ok((dir, exe, active_access))
        }
    }
}

fn cli_manifest_arg() -> Option<std::path::PathBuf> {
    let mut it = std::env::args_os().skip(1);
    while let Some(arg) = it.next() {
        if arg == "--" {
            break;
        }
        if arg == "--manifest" {
            return it.next().map(std::path::PathBuf::from);
        }
    }
    None
}

fn init_boot_log() {
    register_builtin_plugins();
    let explicit_manifest = cli_manifest_arg();
    let manifest = target::discover(explicit_manifest.as_deref());
    let boot_exe_norm = manifest
        .as_ref()
        .and_then(|m| m.exe.as_deref())
        .or_else(|| x86_runtime::game_plugin::primary_default_exe())
        .map(pe_image::normalize_dll_name)
        .unwrap_or_default();
    let boot_defaults = x86_runtime::game_plugin::find_plugin(
        manifest.as_ref().and_then(|m| m.id.as_deref()),
        &boot_exe_norm,
    )
    .map(|p| p.defaults());
    let log_file_name = manifest
        .as_ref()
        .and_then(|m| m.log_name.clone())
        .or_else(|| {
            boot_defaults
                .map(|d| d.log_name.to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "port-runner.log".to_string());
    let log_dir_name = manifest
        .as_ref()
        .and_then(|m| m.log_dir.clone())
        .or_else(|| {
            boot_defaults
                .map(|d| d.log_dir.to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| win32_rt::config::app_config().log_dir_name);
    let log_dir = log_dir_path_for(&log_dir_name);
    let _ = std::fs::create_dir_all(&log_dir);
    let log_path = log_dir.join(&log_file_name);
    let prev_name = format!("{}.prev.log", log_file_name.trim_end_matches(".log"));
    let is_retry = std::env::var_os("PORT_ASLR_RETRY").is_some()
        || std::env::var_os("AW2_ASLR_RETRY").is_some()
        || std::env::var_os("PORT_LOG_APPEND").is_some()
        || std::env::var_os("AW2_LOG_APPEND").is_some();

    if !is_retry {
        if std::fs::metadata(&log_path).is_ok_and(|m| m.len() > 0) {
            let _ = std::fs::copy(&log_path, log_dir.join(prev_name));
        }
    }

    let file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(!is_retry)
        .append(is_retry)
        .open(&log_path)
        .ok();

    let explicit_log_dir = std::env::var_os("PORT_LOG_DIR")
        .or_else(|| std::env::var_os("AW2_LOG_DIR"))
        .is_some_and(|s| !s.is_empty());
    if !explicit_log_dir {
        let tmp_link = std::path::PathBuf::from("/tmp").join(&log_file_name);
        let _ = std::fs::remove_file(&tmp_link);
        #[cfg(unix)]
        let _ = std::os::unix::fs::symlink(&log_path, &tmp_link);
    }

    let _ = BOOT_LOG_PATH.set(log_path.clone());
    std::env::set_var("PORT_LOG_APPEND", "1");
    std::env::set_var("AW2_LOG_APPEND", "1");

    // CLI inspection / offline prewarm modes must keep stdout/stderr connected to the
    // caller (even when piped or launched as a subprocess where isatty(2) == 0).
    let cli_stdout_mode = std::env::args().any(|a| {
        matches!(
            a.as_str(),
            "--prewarm-aot"
                | "--prewarm-shaders"
                | "--verify-vulkan-package"
                | "--emit-static-o"
                | "--aot-to-o"
                | "--list-exports"
                | "--ops-report"
                | "--no-run"
                | "--json"
                | "--diff-test"
                | "--call-export"
                | "--knobs"
                | "-h"
                | "--help"
        )
    });

    let child_stdio_mode = std::env::var_os("PORT_CHILD_STDIO").is_some_and(|v| v == "1");

    unsafe {
        let is_tty = libc::isatty(2) != 0;
        let cwd_root = std::env::current_dir().is_ok_and(|p| p == std::path::Path::new("/"));
        if cwd_root {
            let _ = std::env::set_current_dir(&log_dir);
        }
        if let Some(f) = file {
            if !is_tty && !cli_stdout_mode && !child_stdio_mode {
                use std::os::fd::AsRawFd;
                libc::dup2(f.as_raw_fd(), 1);
                libc::dup2(f.as_raw_fd(), 2);
            } else if let Ok(dup_f) = f.try_clone() {
                let _ = BOOT_LOG_TEE.set(std::sync::Mutex::new(dup_f));
            }
        }
    }

    let os_ver = sysctl_str("kern.osproductversion");
    let os_build = sysctl_str("kern.osversion");
    let hw_model = sysctl_str("hw.model");
    let exe = std::env::current_exe().ok();
    let cwd = std::env::current_dir().ok();
    let argv: Vec<String> = std::env::args().collect();
    let banner = manifest
        .as_ref()
        .and_then(|m| m.name.as_deref())
        .or_else(|| boot_defaults.map(|d| d.app_name).filter(|s| !s.is_empty()))
        .unwrap_or("port-runner");
    boot_log_line(&format!(
        "=== {banner} startup (pid={} ppid={} arch={} rosetta={} macOS={} ({}) model={} retry={:?}) ===",
        std::process::id(),
        unsafe { libc::getppid() },
        std::env::consts::ARCH,
        translated(),
        os_ver,
        os_build,
        hw_model,
        std::env::var("AW2_ASLR_RETRY").ok(),
    ));
    boot_log_line(&format!("exe={exe:?} cwd={cwd:?} argv={argv:?}"));
    boot_log_line(&format!("log_file={}", log_path.display()));

    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let bt = std::backtrace::Backtrace::force_capture();
        let thread = std::thread::current();
        let tname = thread.name().unwrap_or("<unnamed>");
        let msg = format!("PANIC on thread '{tname}': {info}\nBacktrace:\n{bt}");
        boot_log_line(&msg);
        write_last_crash(&msg);
        eprintln!("{msg}");
        prev_hook(info);
    }));
}

/// Feed the x86-64 interpreter profile (`x86_runtime::emu_prof`) into hitch reports
/// and the periodic `out/hitch/emu-prof-<pid>.log`.
fn register_emu_profiler() {
    use win32_rt::hitch::{FuncStartFn, SymbolizeFn};
    use x86_runtime::emu_prof;
    win32_rt::crash::set_guest_state_hook(x86_runtime::emu::current_guest_state);
    win32_rt::stub_registry::set_guest_caller_provider(|| {
        let (gpr, rip) = x86_runtime::emu::current_guest_state()?;
        let rsp = gpr[4];
        if let Some(loader) = win32_rt::try_loader() {
            if rip != 0 && loader.is_guest_pe_code(rip as usize) {
                return Some(rip);
            }
            if rsp >= 0x10000 {
                if let Some(ret_va) = win32_rt::crash::read_u64(rsp) {
                    if loader.is_guest_pe_code(ret_va as usize) {
                        return Some(ret_va);
                    }
                }
            }
        }
        if rip != 0 {
            Some(rip)
        } else if rsp >= 0x10000 {
            win32_rt::crash::read_u64(rsp)
        } else {
            None
        }
    });
    win32_rt::kernel32::memory::set_code_region_hook(x86_runtime::emu::note_code_region);
    if emu_prof::level() == 0 {
        return;
    }
    fn frame(out: &mut String, fs: FuncStartFn<'_>, sym: SymbolizeFn<'_>) {
        emu_prof::append_frame_report(out, &emu_prof::Resolver { func_start: fs, symbolize: sym });
    }
    fn cumulative(out: &mut String, fs: FuncStartFn<'_>, sym: SymbolizeFn<'_>) {
        emu_prof::append_cumulative_report(out, &emu_prof::Resolver { func_start: fs, symbolize: sym });
    }
    win32_rt::hitch::set_cpu_profiler(win32_rt::hitch::CpuProfilerHooks {
        frame_report: frame,
        cumulative_report: cumulative,
        on_frame: emu_prof::on_frame,
    });
}

#[cfg(test)]
fn bridge_port_env_vars() {
    // Synchronize all registered canonical PORT_* knobs with their legacy AW2_* aliases.
    let _ = port_manifest::knobs::apply_manifest_and_aliases(None);
}

fn emit_prewarm_aot_output(args: &Args, reports: &[x86_runtime::emu::AotPrewarmReport]) {
    if args.json {
        #[cfg(feature = "cli")]
        {
            use port_factory::json_output::{JsonEnvelope, JsonObj, JsonValue};
            let prewarmed = reports.iter().filter(|r| r.cache_path.is_some()).count();
            let skipped = reports.len().saturating_sub(prewarmed);
            let total_roots: usize = reports.iter().map(|r| r.roots).sum();
            let total_blocks: usize = reports.iter().map(|r| r.blocks).sum();
            let total_bytes: usize = reports.iter().map(|r| r.code_bytes).sum();
            let modules: Vec<JsonValue> = reports
                .iter()
                .map(|r| {
                    JsonObj::new()
                        .str("module", r.module.clone())
                        .usize("roots", r.roots)
                        .usize("blocks", r.blocks)
                        .usize("code_bytes", r.code_bytes)
                        .opt_str(
                            "cache_path",
                            r.cache_path.as_ref().map(|p| p.display().to_string()),
                        )
                        .opt_str("skipped_reason", r.skipped_reason.clone())
                        .build()
                })
                .collect();
            let data = JsonObj::new()
                .usize("modules_prewarmed", prewarmed)
                .usize("modules_skipped", skipped)
                .usize("total_roots", total_roots)
                .usize("total_blocks", total_blocks)
                .usize("total_code_bytes", total_bytes)
                .val("modules", JsonValue::Array(modules))
                .build();
            run_limits::write_json_stdout(&JsonEnvelope::ok("port-runner", data).to_json_pretty());
        }
        return;
    }
    print_aot_prewarm_summary(reports);
}

fn print_aot_prewarm_summary(reports: &[x86_runtime::emu::AotPrewarmReport]) {
    println!("=== Offline AOT Block-Cache Prewarm Summary ===");
    if reports.is_empty() {
        println!("  (no mapped PE modules)");
        return;
    }
    println!(
        "  {:<32} {:>8} {:>9} {:>12}  {}",
        "MODULE", "ROOTS", "BLOCKS", "CODE BYTES", "CACHE PATH / STATUS"
    );
    println!("  {}", "-".repeat(100));
    let mut prewarmed = 0usize;
    let mut skipped = 0usize;
    let mut total_roots = 0usize;
    let mut total_blocks = 0usize;
    let mut total_bytes = 0usize;
    for r in reports {
        total_roots += r.roots;
        total_blocks += r.blocks;
        total_bytes += r.code_bytes;
        let status = if let Some(ref p) = r.cache_path {
            prewarmed += 1;
            p.display().to_string()
        } else {
            skipped += 1;
            format!(
                "SKIPPED ({})",
                r.skipped_reason.as_deref().unwrap_or("unknown reason")
            )
        };
        println!(
            "  {:<32} {:>8} {:>9} {:>12}  {}",
            r.module, r.roots, r.blocks, r.code_bytes, status
        );
    }
    println!("  {}", "-".repeat(100));
    println!(
        "  Total: {} module(s) prewarmed, {} skipped, {} root(s), {} ARM64 block(s), {} bytes ({} KiB)",
        prewarmed,
        skipped,
        total_roots,
        total_blocks,
        total_bytes,
        total_bytes >> 10
    );
}

#[cfg(target_arch = "aarch64")]
fn print_static_macho_summary(reports: &[x86_runtime::emu::static_macho::StaticMachoReport]) {
    println!("=== Static ARM64 Mach-O (.aot.o) Emission Summary ===");
    if reports.is_empty() {
        println!("  (no static Mach-O objects emitted)");
        return;
    }
    println!(
        "  {:<28} {:<8} {:>8} {:>7} {:>8} {:>10}  {}",
        "MODULE", "PLAT", "BLOCKS", "SKIP", "LINKS", "OBJ BYTES", "OUTPUT PATH"
    );
    println!("  {}", "-".repeat(106));
    let mut total_blocks = 0usize;
    let mut total_skipped = 0usize;
    let mut total_links = 0usize;
    let mut total_bytes = 0usize;
    for r in reports {
        total_blocks += r.emitted_blocks;
        total_skipped += r.skipped_reloc_blocks;
        total_links += r.linked_direct;
        total_bytes += r.object_bytes;
        println!(
            "  {:<28} {:<8} {:>8} {:>7} {:>8} {:>10}  {}",
            r.module_name,
            r.platform,
            r.emitted_blocks,
            r.skipped_reloc_blocks,
            r.linked_direct,
            r.object_bytes,
            r.output_path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "<memory>".into())
        );
    }
    println!("  {}", "-".repeat(106));
    println!(
        "  Total: {} object(s), {} ARM64 block(s) ({} skipped reloc), {} direct link(s), {} bytes ({} KiB)",
        reports.len(),
        total_blocks,
        total_skipped,
        total_links,
        total_bytes,
        total_bytes >> 10
    );
}

/// Ensure the C-ABI static AOT symbols required by linked `.aot.o` objects stay alive
/// in static archives (`libport_loader.a`) even under aggressive linker dead-stripping.
#[inline(never)]
fn anchor_static_aot_symbols() {
    let reg = x86_runtime::emu::exec_mem::port_static_aot_register_desc as *const () as usize;
    std::hint::black_box(reg);
    #[cfg(target_arch = "aarch64")]
    {
        let hx = x86_runtime::emu::port_static_aot_host_xfer as *const () as usize;
        std::hint::black_box(hx);
    }
}

#[cfg(not(target_os = "ios"))]
fn init_embedded_log() {
    let log_dir = log_dir_path();
    let _ = std::fs::create_dir_all(&log_dir);
    let log_path = log_dir.join("port-runner.log");
    if let Ok(f) = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&log_path)
    {
        let _ = BOOT_LOG_PATH.set(log_path);
        let _ = BOOT_LOG_TEE.set(std::sync::Mutex::new(f));
    }
}

pub(crate) fn run_embedded(args: Args) -> anyhow::Result<()> {
    register_builtin_plugins();
    #[cfg(target_os = "ios")]
    ios_host::configure_launch(&args)?;
    #[cfg(not(target_os = "ios"))]
    init_embedded_log();
    run_with_args(args, true, false)
}

fn resolve_fail_on_unimpl_op(
    cli_flag: Option<bool>,
    env_val: Option<&str>,
    is_bringup_run: bool,
) -> bool {
    if let Some(v) = cli_flag {
        return v;
    }
    if let Some(raw) = env_val.map(str::trim).filter(|s| !s.is_empty()) {
        return x86_runtime::emu::parse_env_bool(raw);
    }
    is_bringup_run
}

fn strip_child_process_aot_env() {
    for k in [
        "PORT_AOT_DIR",
        "AW2_DLL_AOT_DIR",
        "PORT_AOT_FALLBACK_DIR",
        "PORT_AOT_DYLIB",
        "AW2_AOT_DYLIB",
        "PORT_AOT_BUILD",
        "AW2_DLL_AOT_BUILD",
        "PORT_JIT_PROFILE",
        "AW2_JIT_PROFILE",
    ] {
        std::env::remove_var(k);
    }
    std::env::set_var("PORT_AOT", "0");
    std::env::set_var("AW2_DLL_AOT", "0");
}

fn apply_cli_upscaler_env(mode: port_manifest::UpscalerMode) {
    let mfx = if mode.metalfx_enabled() { "1" } else { "0" };
    let tmfx = if mode.temporal_enabled() { "1" } else { "0" };
    std::env::set_var("PORT_UPSCALER", mode.as_str());
    std::env::set_var("PORT_METALFX", mfx);
    std::env::set_var("AW2_METALFX", mfx);
    std::env::set_var("PORT_METALFX_TEMPORAL", tmfx);
    std::env::set_var("AW2_METALFX_TEMPORAL", tmfx);
}

fn apply_cli_nr_env(args: &Args) {
    if args.nr {
        std::env::set_var("PORT_NR", "1");
    }
    if let Some(ref dir) = args.nr_model {
        std::env::set_var("PORT_NR_MODEL", dir);
    }
    if let Some(ref mode) = args.dlss {
        std::env::set_var("PORT_DLSS", mode);
    }
    if let Some(ref dll) = args.dlss_dll {
        std::env::set_var("PORT_DLSS_DLL", dll);
    }
    if let Some(ref mode) = args.dlssd {
        std::env::set_var("PORT_DLSSD", mode);
    }
    if let Some(ref dll) = args.dlssd_dll {
        std::env::set_var("PORT_DLSSD_DLL", dll);
    }
    if args.dlss45 {
        std::env::set_var("PORT_DLSS45", "1");
    }
    if let Some(ref dll) = args.dlss45_dll {
        std::env::set_var("PORT_DLSS45_DLL", dll);
    }
    if let Some(ref preset) = args.dlss45_preset {
        std::env::set_var("PORT_DLSS45_PRESET", preset);
    }
    if let Some(ref prec) = args.dlss45_precision {
        std::env::set_var("PORT_DLSS45_PRECISION", prec);
    }
    if args.dlssg {
        std::env::set_var("PORT_DLSSG", "1");
    }
    if let Some(ref dll) = args.dlssg_dll {
        std::env::set_var("PORT_DLSSG_DLL", dll);
    }
    if let Some(mult) = args.dlssg_multiplier {
        std::env::set_var("PORT_DLSSG_MULTIPLIER", mult.to_string());
    }
}

fn force_emit_static_o_env() {
    // Static signed __TEXT cannot self-patch runtime literal slots or LSE2 traps:
    // route inline plain-call pointers through writable `(__DATA, __saot_got)` via
    // `adrp; ldr` and keep inline unaligned TSO checks enabled unless the caller
    // opts into profile-guided static LSE2 (`PORT_JIT_STATIC_LSE2=1`).
    std::env::set_var("PORT_JIT_STATIC_GOT", "1");
    let static_lse2 = std::env::var("PORT_JIT_STATIC_LSE2")
        .ok()
        .is_some_and(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes" | "on"));
    std::env::set_var("PORT_JIT_LSE2_TRAP", if static_lse2 { "1" } else { "0" });
    #[cfg(target_arch = "aarch64")]
    if static_lse2 {
        x86_runtime::emu::enable_lse2_trap();
    }
    std::env::set_var("PORT_HEADLESS", "1");
    std::env::set_var("AW2_HEADLESS", "1");
}

#[cfg(target_os = "macos")]
fn configure_bundle_paths(args: &mut Args) -> anyhow::Result<()> {
    use std::path::Path;
    let exe = std::env::current_exe()?.canonicalize()?;
    let Some(contents) = win32_rt::path::detect_app_bundle_contents(&exe) else {
        return Ok(());
    };
    let game = contents.join("Resources/Game");
    if !args.explicit_game_dir
        && args
            .pe_path
            .as_ref()
            .and_then(|p| p.canonicalize().ok())
            .is_some_and(|p| p.starts_with(&game))
    {
        args.game_dir = game;
        args.explicit_game_dir = true;
    }
    for (key, value) in
        port_manifest::bundle_paths::runtime_paths(&contents, "com.portfactory.standalone")
    {
        if !key.contains("FALLBACK") && value != Path::new("0") && value != Path::new("off") {
            dxil_metal::precompiled::ensure_outside_bundle(&contents, &value)?;
        }
        std::env::set_var(key, value);
    }
    for path in args.aot_dir.iter().chain(&args.drive_c_dir) {
        dxil_metal::precompiled::ensure_outside_bundle(&contents, path)?;
    }
    win32_rt::path::protect_native_subtree(&contents);
    #[cfg(target_arch = "aarch64")]
    if std::env::var_os("PORT_CHILD_PROCESS").is_some_and(|v| v == "1")
        && args
            .pe_path
            .as_ref()
            .and_then(|p| p.canonicalize().ok())
            .is_some_and(|p| p.starts_with(contents.join("Resources/Game")))
    {
        // Use only the parent's protected cache and the signed seed directory.
        // Never enable offline compilation or an arbitrary native library here.
        let cache = std::path::PathBuf::from(std::env::var_os("PORT_AOT_DIR").unwrap());
        win32_rt::path::protect_native_subtree(&cache);
        std::env::set_var("PORT_AOT_FALLBACK_DIR", contents.join("Resources/AotCache"));
        let mode = if std::env::var_os("PORT_AOT").is_some_and(|v| v == "0") {
            "0"
        } else {
            "1"
        };
        std::env::set_var("PORT_AOT", mode);
        std::env::set_var("AW2_DLL_AOT", mode);
        std::env::remove_var("PORT_AOT_BUILD");
        std::env::remove_var("AW2_DLL_AOT_BUILD");
        x86_runtime::emu::enable_bundled_child_aot();
    }
    Ok(())
}

/// Apply CLI overrides, `game.toml [knobs]`, and canonical/legacy env aliases before any
/// runtime subsystem or knob-backed CLI default (`PORT_GAME_DIR`, `PORT_AUDIO_HARNESS`) is
/// consumed. Returns the temporary AOT stage directory created for `--emit-static-o`, if any.
fn apply_startup_manifest_knobs(
    args: &mut Args,
    manifest: Option<&port_manifest::GameManifest>,
    manifest_dir: Option<&std::path::Path>,
    child_process_mode: bool,
) -> anyhow::Result<Option<std::path::PathBuf>> {
    if child_process_mode && x86_runtime::emu::disk_aot_disabled() {
        x86_runtime::emu::set_disk_aot_disabled(true);
        strip_child_process_aot_env();
    }
    let mut temp_static_aot_stage: Option<std::path::PathBuf> = None;
    if let Some(ref out_dir) = args.emit_static_o {
        force_emit_static_o_env();
        if args.aot_dir.is_none() {
            let stage = out_dir.join(format!(".aot-stage-{}", std::process::id()));
            std::fs::create_dir_all(&stage)?;
            std::env::set_var("PORT_AOT_DIR", &stage);
            temp_static_aot_stage = Some(stage);
        }
    }
    if !child_process_mode {
        if let Some(ref dir) = args.aot_dir {
            std::env::set_var("PORT_AOT_DIR", dir);
        }
    }
    if let Some(m) = manifest {
        if !args.explicit_exe {
            if let Some(exe) = &m.exe {
                args.exe = exe.replace('\\', "/");
            }
        }
        if let Some(app_id) = &m.steam_app_id {
            if std::env::var_os("STEAM_APPID").is_none() {
                std::env::set_var("STEAM_APPID", app_id);
                std::env::set_var("SteamAppId", app_id);
                std::env::set_var("SteamGameId", app_id);
            }
        }
        if !child_process_mode {
            if let Some(aot_dir) = &m.aot_dir {
                let trimmed = aot_dir.trim();
                if !trimmed.is_empty()
                    && args.aot_dir.is_none()
                    && std::env::var_os("PORT_AOT_DIR").is_none()
                    && std::env::var_os("AW2_DLL_AOT_DIR").is_none()
                {
                    let p = std::path::PathBuf::from(trimmed);
                    let resolved = if p.is_relative() {
                        manifest_dir.map_or(p.clone(), |d| d.join(&p))
                    } else {
                        p
                    };
                    std::env::set_var("PORT_AOT_DIR", resolved);
                }
            }
            if let Some(aot) = &m.aot_dylibs {
                if !aot.is_empty()
                    && std::env::var_os("PORT_AOT_DYLIB").is_none()
                    && std::env::var_os("AW2_AOT_DYLIB").is_none()
                {
                    std::env::set_var("PORT_AOT_DYLIB", aot);
                }
            }
        }
    }
    if args.prewarm_aot || args.prewarm_shaders || args.verify_pso_cache || args.emit_static_o.is_some() {
        std::env::set_var("PORT_HEADLESS", "1");
        std::env::set_var("AW2_HEADLESS", "1");
    } else if args.list_exports || args.call_export.is_some() || args.no_run {
        if std::env::var_os("PORT_HEADLESS").is_none() && std::env::var_os("AW2_HEADLESS").is_none() {
            std::env::set_var("PORT_HEADLESS", "1");
        }
    }
    if let Some(first_pso_m) = args.pso_manifest_dirs.first() {
        std::env::set_var("PORT_PSO_MANIFEST", first_pso_m);
        std::env::set_var("AW2_PSO_MANIFEST", first_pso_m);
    }
    if let Some(ref drive_c) = args.drive_c_dir {
        std::env::set_var("TRANSLATOR_HOME", drive_c);
        std::env::set_var("AW2_DRIVE_C", drive_c);
    }
    if let Some(mode) = args.upscaler {
        apply_cli_upscaler_env(mode);
    }
    apply_cli_nr_env(args);
    port_manifest::knobs::apply_manifest_and_aliases(manifest)
        .map_err(anyhow::Error::msg)?;

    // Scope default writable shader & PSO manifests per game (`game.toml` `[app] id`) when the
    // user did not override `PORT_PSO_MANIFEST` / `PORT_SHADER_MANIFEST`, preventing cross-game
    // manifest pollution while keeping legacy shared defaults when no `game.toml` is active.
    if let Some(app_id) = manifest
        .and_then(|m| m.id.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        d3d12_metal::metal::pso_manifest::scope_default_manifests_for_app_id(app_id);
    }

    // Re-enforce mandatory process invariants so neither inherited env vars nor
    // `game.toml [knobs]` can disable child-process AOT isolation or static-PIC codegen.
    if child_process_mode && x86_runtime::emu::disk_aot_disabled() {
        strip_child_process_aot_env();
    }
    if child_process_mode && !x86_runtime::emu::disk_aot_disabled() {
        for key in ["PORT_AOT_DYLIB", "AW2_AOT_DYLIB"] {
            let Some(value) = std::env::var_os(key) else {
                continue;
            };
            let exe = std::env::current_exe()?.canonicalize()?;
            let contents = win32_rt::path::detect_app_bundle_contents(&exe)
                .ok_or_else(|| anyhow::anyhow!("missing child bundle"))?;
            if !std::env::split_paths(&value).all(|p| {
                p.canonicalize()
                    .is_ok_and(|p| p.starts_with(contents.join("Frameworks")) && p.is_file())
            }) {
                std::env::remove_var(key);
            }
        }
    }
    if args.emit_static_o.is_some() {
        force_emit_static_o_env();
        // Defaults for offline native code only. Explicit tuning from the
        // manifest or environment wins (audit builds pass 0 explicitly).
        for (name, value) in [
            ("PORT_JIT_OPT", "15"),
            ("PORT_AOT_OPT", "1"),
            ("PORT_JIT_FAST_NAN", "1"),
            ("PORT_JIT_BUDGET_LIGHT", "1"),
        ] {
            if std::env::var_os(name).is_none() {
                std::env::set_var(name, value);
            }
        }
    }

    // Consume `PORT_GAME_DIR` and `PORT_AUDIO_HARNESS` after manifest `[knobs]` and aliases
    // have been applied (explicit `--game-dir` / `--pe` / `--audio-harness` CLI flags still win).
    if !args.explicit_game_dir && args.pe_path.is_none() {
        args.game_dir = default_game_dir();
    }
    if !args.audio_harness {
        args.audio_harness = env_audio_harness();
    }

    Ok(temp_static_aot_stage)
}

fn builtin_override_spec(args: &Args) -> Option<String> {
    if args.no_builtin_overrides {
        Some("0".to_string())
    } else {
        std::env::var("PORT_BUILTIN_OVERRIDES")
            .or_else(|_| std::env::var("AW2_BUILTIN_OVERRIDES"))
            .ok()
            .filter(|v| !v.is_empty())
    }
}

fn route_authorizes_native_module(
    routing: &port_manifest::DllRoutingTable,
    guest_dll: &str,
) -> bool {
    let norm = pe_image::normalize_dll_name(guest_dll);
    let canon = win32_rt::canonical_dll(guest_dll);
    let self_ok = match routing.route(&norm) {
        port_manifest::DllRoute::Builtin { provider: None } => true,
        port_manifest::DllRoute::Builtin { provider: Some(p) } => {
            win32_rt::canonical_dll(&p) == canon
        }
        _ => false,
    };
    if !self_ok {
        return false;
    }
    if canon != norm {
        if let Some(canon_route) = routing.routes().get(&canon) {
            match canon_route {
                port_manifest::DllRoute::Builtin { provider: None } => {}
                port_manifest::DllRoute::Builtin { provider: Some(p) }
                    if win32_rt::canonical_dll(p) == canon => {}
                _ => return false,
            }
        }
    }
    true
}

fn is_live_run(args: &Args) -> bool {
    !args.no_run
        && !args.prewarm_aot
        && !args.prewarm_shaders
        && args.emit_static_o.is_none()
        && !args.list_exports
        && !args.diff_test
        && !args.audio_harness
}

fn configure_manifest_native_modules(
    manifest: &port_manifest::GameManifest,
    base_dir: &std::path::Path,
    routing: &port_manifest::DllRoutingTable,
    child_process_mode: bool,
    live_run: bool,
) -> Vec<std::sync::Arc<win32_rt::native_module::NativeModuleBinding>> {
    if !live_run {
        if !manifest.native_modules.is_empty() {
            log::info!(
                "port-runner: offline/non-live mode — skipping {} manifest native module(s) without calling dlopen",
                manifest.native_modules.len()
            );
        }
        return Vec::new();
    }
    if child_process_mode {
        if !manifest.native_modules.is_empty() {
            log::warn!(
                "port-runner: child-process mode — disabling {} manifest native module(s) (fail-closed)",
                manifest.native_modules.len()
            );
        }
        return win32_rt::DllRegistry::disable_native_modules_for_child_process(manifest, base_dir);
    }

    let mut out = Vec::new();
    for (dll, spec) in &manifest.native_modules {
        let resolved = win32_rt::native_module::resolve_module_path(&spec.path, base_dir);
        // Protect every declared path and its transitive Mach-O dependencies before guest
        // execution even when skipped by routing.
        let _ = win32_rt::native_module::protect_native_module_tree(&resolved);
        if !route_authorizes_native_module(routing, dll) {
            log::info!(
                "port-runner: skipping native module {} (effective route {:?} does not authorize native builtin)",
                dll,
                routing.route(dll)
            );
            continue;
        }
        out.push(win32_rt::DllRegistry::register_native_module(
            dll,
            resolved,
            &spec.exports,
        ));
    }
    out
}

fn run_with_args(mut args: Args, embedded_host: bool, linked_static: bool) -> anyhow::Result<()> {
    use anyhow::bail;
    use win32_rt as w;

    register_builtin_plugins();
    if args.knobs {
        return print_knobs_report(&args);
    }
    anchor_static_aot_symbols();
    raise_fd_limit();
    if let Some(ref aot_in) = args.aot_to_o {
        #[cfg(target_arch = "aarch64")]
        {
            use x86_runtime::emu::static_macho::{
                emit_macho_object_from_aot_file, MachoPlatform,
            };
            let plat = MachoPlatform::parse(&args.static_platform).ok_or_else(|| {
                anyhow::anyhow!(
                    "invalid --static-platform {:?} (expected ios, ios-sim, or macos)",
                    args.static_platform
                )
            })?;
            let out_path = args.out_path.clone().unwrap_or_else(|| aot_in.with_extension("aot.o"));
            let rep = emit_macho_object_from_aot_file(aot_in, &out_path, plat)
                .map_err(anyhow::Error::msg)?;
            print_static_macho_summary(&[rep]);
            return Ok(());
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            let _ = aot_in;
            bail!("--aot-to-o requires an aarch64 host");
        }
    }
    let child_process_mode = std::env::var_os("PORT_CHILD_PROCESS").is_some_and(|v| v == "1");
    if let Ok(encoded_protected) = std::env::var("PORT_CHILD_PROTECTED_NATIVE") {
        std::env::remove_var("PORT_CHILD_PROTECTED_NATIVE");
        let n = w::path::apply_encoded_protected_native(&encoded_protected);
        if n > 0 {
            log::info!(
                "port-runner: inherited {n} protected native path(s) from parent process"
            );
        }
    }
    let (manifest, manifest_dir, manifest_path) =
        match target::discover_with_path(args.manifest_path.as_deref()) {
            Some((m, path)) => (Some(m), path.parent().map(|d| d.to_path_buf()), Some(path)),
            None => (None, None, None),
        };
    if let Some(ref mp) = manifest_path {
        // Protect explicit `--manifest` / `PORT_MANIFEST` files before guest execution so
        // neither the parent guest nor any guest-spawned child can tamper with them.
        w::path::protect_native_file(mp);
        std::env::set_var("PORT_MANIFEST", mp);
    }
    #[cfg(target_os = "macos")]
    configure_bundle_paths(&mut args)?;
    let temp_static_aot_stage = apply_startup_manifest_knobs(
        &mut args,
        manifest.as_ref(),
        manifest_dir.as_deref(),
        child_process_mode,
    )?;
    // Resolve this after manifest/environment precedence and before any
    // MAP_JIT probe. Offline actions still need the writable compiler.
    if linked_static && is_live_run(&args) && !child_process_mode
        && port_manifest::knobs::get_str("PORT_EXEC_MODE") == "auto"
        && !x86_runtime::emu::exec_mem::has_registered_static_lse2()
    {
        std::env::set_var("PORT_EXEC_MODE", "static-aot");
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        sm13_metal::register_pso_hooks();
        opengl_metal::register_pso_hooks();
        vulkan_metal::register_pso_hooks();
    }
    #[cfg(target_os = "macos")]
    if !embedded_host {
        let exe = vulkan_package::activate(
            args.required_vulkan_package.as_deref(),
            manifest_path.as_deref(),
            manifest.as_ref().and_then(|m| m.exe.as_deref()),
        )?;
        dxil_metal::precompiled::activate_for_executable(&exe)
            .map_err(|e| anyhow::anyhow!("precompiled shader bundle: {e}"))?;
        if let Some(package) = dxil_metal::vulkan_bundle::active() {
            let sealed_utilities =
                vulkan_package::check(&args, manifest.as_ref(), &exe, child_process_mode, package)?;
            if args.verify_vulkan_package {
                vulkan_package::verify_libraries(package, sealed_utilities, args.json)?;
                return Ok(());
            }
        } else if args.verify_vulkan_package {
            bail!("--verify-vulkan-package requires a packaged Vulkan store");
        }
        if (args.prewarm_shaders || args.verify_pso_cache)
            && dxil_metal::precompiled::active().is_none()
        {
            if let Some(root) = std::env::var_os("PORT_PRECOMPILED_REPLAY_ROOT") {
                let cache =
                    std::env::var_os("PORT_PRECOMPILED_REPLAY_CACHE").map(std::path::PathBuf::from);
                dxil_metal::precompiled::activate_for_replay(
                    std::path::Path::new(&root),
                    cache.as_deref(),
                )
                .map_err(|e| anyhow::anyhow!("precompiled shader replay: {e}"))?;
            }
        }
        if dxil_metal::precompiled::active().is_some() && !args.pso_manifest_dirs.is_empty() {
            bail!("a precompiled app uses its bundled pipeline manifest");
        }
        #[cfg(feature = "cli")]
        shader_prewarm::select_loose_utilities(args.prewarm_shaders)?;
    }
    #[cfg(target_os = "ios")]
    dxil_metal::precompiled::activate_for_ios_executable(&std::env::current_exe()?)
        .map_err(|e| anyhow::anyhow!("precompiled iOS shaders: {e}"))?;
    #[cfg(target_os = "ios")]
    if let Some(bundle) = dxil_metal::precompiled::active() {
        d3d12_metal::metal::pso_manifest::verify_mobile_stages(bundle).map_err(anyhow::Error::msg)?;
    }
    let is_bringup_run = !embedded_host && target::bundled_game_dir().is_none();
    let fail_on_unimpl = resolve_fail_on_unimpl_op(
        args.fail_on_unimpl_op,
        std::env::var("PORT_FAIL_ON_UNIMPL_OP").ok().as_deref(),
        is_bringup_run,
    );
    x86_runtime::emu::set_fail_on_unimpl_op(fail_on_unimpl);

    if args.prewarm_shaders || args.verify_pso_cache {
        // This path returns before the gameplay logger is installed. Preserve
        // stage, key and unsupported-feature diagnostics on stderr for builders.
        let _ = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn"))
            .try_init();
        #[cfg(feature = "cli")]
        let msl_pipeline = shader_prewarm::start_msl_reuse(args.prewarm_shaders)?;
        #[cfg(feature = "cli")]
        let utility_pipelines = shader_prewarm::prepare_bundled_utilities(!args.prewarm_shaders)?;
        let explicit_dirs = (!args.pso_manifest_dirs.is_empty())
            .then_some(args.pso_manifest_dirs.as_slice());
        let mut rep = if args.prewarm_shaders {
            d3d12_metal::metal::pso_manifest::prewarm_for_current_device_dirs(
                explicit_dirs,
                args.prewarm_jobs,
                false,
            )
            .map_err(anyhow::Error::msg)?
        } else {
            d3d12_metal::metal::pso_manifest::PrewarmReport::default()
        };
        // A manifest can be completely warm while the newly selected
        // utility library is cold. Selective replay skips its normal flush
        // in that case. Publish those descriptors before strict verification
        // and report the actual archive path even on a utility-only build.
        #[cfg(feature = "cli")]
        if args.prewarm_shaders && utility_pipelines != 0 && rep.archive_written.is_none() {
            rep.archive_written = d3d12_metal::metal::pipeline::pso_cache()
                .map_err(anyhow::Error::msg)?
                .flush()
                .map_err(|e| anyhow::anyhow!("publishing Metal utility pipelines: {e}"))?;
        }
        if args.verify_pso_cache {
            let ver = d3d12_metal::metal::pso_manifest::verify_cache_hits_for_current_device(
                explicit_dirs,
                args.prewarm_jobs,
            )
            .map_err(anyhow::Error::msg)?;
            if rep.device_identity.is_empty() {
                rep.device_identity = ver.device_identity.clone();
            }
            rep.verified = Some(ver);
        }
        let prewarm_failed = args.prewarm_shaders && (rep.tier1_failed > 0 || rep.pso_failed > 0);
        let verify_ok = rep.verified.as_ref().is_none_or(|v| v.passed());
        let exit_code = if !verify_ok {
            run_limits::exit_codes::VERIFICATION_FAILED
        } else if prewarm_failed {
            run_limits::exit_codes::RUNTIME_ERROR
        } else {
            run_limits::exit_codes::OK
        };
        if args.json {
            #[cfg(feature = "cli")]
            {
                use port_factory::json_output::{JsonEnvelope, JsonObj};
                // Report the pipeline actually used, including the exact namespace
                // that a fresh, tool-free cache-only verifier must reopen.
                let (namespace, compiler, backend) = if rep.device_identity.is_empty() {
                    ("", "", "")
                } else {
                    let pipe = dxil_metal::ShaderPipeline::global()?;
                    let backend = match pipe.backend() {
                        dxil_metal::BackendKind::InProcess => "inprocess",
                        dxil_metal::BackendKind::Helper => "helper",
                        dxil_metal::BackendKind::CacheOnly => "cache-only",
                    };
                    (
                        pipe.converter_fingerprint(),
                        pipe.policy().as_str(),
                        backend,
                    )
                };
                let mut obj = JsonObj::new()
                    .str("device_identity", rep.device_identity.clone())
                    .str("shader_namespace", namespace)
                    .str("shader_compiler", compiler)
                    .str("shader_backend", backend)
                    .bool("was_cold_device", rep.was_cold_device)
                    .usize("manifests_processed", rep.manifests_processed)
                    .usize("tier1_compiled", rep.tier1_compiled)
                    .usize("tier1_total", rep.tier1_total)
                    .usize("tier1_failed", rep.tier1_failed)
                    .usize("tier1_cache_hits", rep.tier1_cache_hits)
                    .usize("tier1_new_compiles", rep.tier1_new_compiles)
                    .usize("tier1_stage_reuses", rep.tier1_stage_reuses)
                    .usize("tier1_native_probes", rep.tier1_native_probes)
                    .usize("tier1_native_probe_hits", rep.tier1_native_probe_hits)
                    .usize("utility_pipelines", utility_pipelines)
                    .usize("pso_compiled", rep.pso_compiled)
                    .usize("pso_total", rep.pso_total)
                    .usize("pso_failed", rep.pso_failed)
                    .usize("pso_archive_hits", rep.pso_archive_hits)
                    .usize("pso_memory_hits", rep.pso_memory_hits)
                    .usize("pso_new_compiles", rep.pso_new_compiles)
                    .opt_str(
                        "archive_written",
                        rep.archive_written.as_ref().map(|p| p.display().to_string()),
                    )
                    .u64("elapsed_ms", rep.elapsed_ms);
                if let Some(stats) = msl_pipeline.and_then(dxil_metal::ShaderPipeline::msl_reuse_stats) {
                    obj = obj.val("msl_reuse", port_factory::pso_prewarm::msl_reuse_json(stats));
                }
                if let Some(ref v) = rep.verified {
                    obj = obj.val(
                        "verify",
                        JsonObj::new()
                            .bool("passed", v.passed())
                            .usize("archives_loaded", v.archives_loaded)
                            .usize("indexed_keys", v.indexed_keys)
                            .usize("pso_total", v.pso_total)
                            .usize("pso_hits", v.pso_hits)
                            .usize("pso_misses", v.pso_misses)
                            .u64("archive_hits", v.archive_hits)
                            .u64("memory_hits", v.memory_hits)
                            .u64("compiles", v.compiles)
                            .usize("tier1_total", v.tier1_total)
                            .usize("tier1_hits", v.tier1_hits)
                            .usize("tier1_misses", v.tier1_misses)
                            .u64("tier1_compiles", v.tier1_compiles)
                            .u64("elapsed_ms", v.elapsed_ms)
                            .build(),
                    );
                }
                let err_msg = if !verify_ok {
                    Some("PSO archive cache verification reported misses or compiles".to_string())
                } else if prewarm_failed {
                    Some(format!(
                        "shader/PSO prewarm reported {} Tier-1 and {} PSO failure(s)",
                        rep.tier1_failed, rep.pso_failed
                    ))
                } else {
                    None
                };
                run_limits::write_json_stdout(
                    &JsonEnvelope::with_status("port-runner", exit_code, obj.build(), err_msg)
                        .to_json_pretty(),
                );
            }
            if exit_code != run_limits::exit_codes::OK {
                std::process::exit(exit_code);
            }
            return Ok(());
        }
        println!("=== Metal 4 Shader & PSO Prewarm Summary ===");
        println!("  Device / OS      : {}", if rep.device_identity.is_empty() { "(no manifests found)" } else { &rep.device_identity });
        if args.prewarm_shaders {
            println!("  Cold Device      : {}", rep.was_cold_device);
            println!(
                "  Tier-1 Shaders   : {}/{} standalone requests ready (failed={})",
                rep.tier1_compiled, rep.tier1_total, rep.tier1_failed
            );
            println!(
                "  Stage work       : cache_hits={}, new_compiles={}, stage_reuses={}",
                rep.tier1_cache_hits, rep.tier1_new_compiles, rep.tier1_stage_reuses
            );
            #[cfg(feature = "cli")]
            if let Some(stats) = msl_pipeline.and_then(dxil_metal::ShaderPipeline::msl_reuse_stats) {
                println!("  {}", port_factory::pso_prewarm::msl_reuse_summary(stats));
            }
            if rep.tier1_native_probes != 0 || rep.tier1_native_probe_hits != 0 {
                println!(
                    "  Native checks    : probes={}, probe_hits={}",
                    rep.tier1_native_probes, rep.tier1_native_probe_hits
                );
            }
            println!(
                "  Metal 4 PSOs     : {}/{} ready (archive_hits={}, memory_hits={}, new_compiles={}, failed={})",
                rep.pso_compiled,
                rep.pso_total,
                rep.pso_archive_hits,
                rep.pso_memory_hits,
                rep.pso_new_compiles,
                rep.pso_failed
            );
            if let Some(p) = &rep.archive_written {
                println!("  Archive Written  : {}", p.display());
            }
            println!("  Elapsed          : {} ms", rep.elapsed_ms);
        }
        if let Some(ref v) = rep.verified {
            println!(
                "  Archive Verify   : {} (pso {}/{} hit, {} miss; tier1 {}/{} hit, {} miss; archives={}, indexed_keys={}, archive_hits={}, memory_hits={}, compiles={}, tier1_compiles={}, {} ms)",
                if v.passed() { "PASS" } else { "FAIL" },
                v.pso_hits,
                v.pso_total,
                v.pso_misses,
                v.tier1_hits,
                v.tier1_total,
                v.tier1_misses,
                v.archives_loaded,
                v.indexed_keys,
                v.archive_hits,
                v.memory_hits,
                v.compiles,
                v.tier1_compiles,
                v.elapsed_ms
            );
        }
        if exit_code != run_limits::exit_codes::OK {
            std::process::exit(exit_code);
        }
        return Ok(());
    }

    if args.pe_path.is_none() && args.exe.is_empty() {
        return Err(usage_err("no target executable specified (pass --pe PATH, --manifest FILE, or --game-dir DIR --exe NAME)"));
    }

    let norm = pe_image::normalize_dll_name(&args.exe);
    let plugin = if args.no_game_hooks {
        None
    } else {
        x86_runtime::game_plugin::find_plugin(
            manifest.as_ref().and_then(|m| m.id.as_deref()),
            &norm,
        )
    };
    let plugin_defaults = plugin.map(|p| p.defaults());
    let preferred_base_retry = manifest
        .as_ref()
        .and_then(|m| m.preferred_base_retry)
        .or_else(|| plugin_defaults.map(|d| d.preferred_base_retry))
        .unwrap_or(false);
    let exe_reservation = if !embedded_host {
        let probe_pe_path = args
            .pe_path
            .clone()
            .unwrap_or_else(|| args.game_dir.join(&args.exe));
        let pe_win = loader::peek_pe_preferred_window(&probe_pe_path);
        let probe_window = match pe_win {
            Some((pe_base, pe_size, false)) => {
                let static_base = args.static_exe_base
                    .or_else(|| x86_runtime::emu::exec_mem::static_aot_preferred_base(&norm));
                let aot_base = static_base
                    .or_else(|| x86_runtime::emu::aot_cached_preferred_base(&norm, pe_size));
                let prewarm_exe = args.prewarm_aot || args.emit_static_o.is_some();
                let live_run = !args.no_run && !args.list_exports && !args.ops_report;
                // A linked runner can occupy the guest's preferred window.
                // Exercise the same placement policy in load-only checks.
                if preferred_base_retry || prewarm_exe || static_base.is_some() || (live_run && aot_base.is_some()) {
                    let target_base = aot_base.unwrap_or(pe_base);
                    let target_size = if preferred_base_retry && static_base.is_none() {
                        pe_size.max(0x0400_0000)
                    } else {
                        pe_size
                    };
                    Some((target_base, target_size))
                } else {
                    None
                }
            }
            Some(_) => None,
            None => preferred_base_retry.then_some((0x1_4000_0000, 0x0400_0000)),
        };
        ensure_avx_env(&args, probe_window)
    } else {
        None
    };
    // A linked EXE can fit while earlier host allocations still occupy one
    // of its DLLs. Hold available slots before process and builtin setup.
    let mut dependencies = Vec::new();
    if exe_reservation.is_some() {
        for (name, base, size) in x86_runtime::emu::exec_mem::static_aot_dependency_windows(&norm) {
            match loader::ImageReservation::try_reserve(base, size) {
                Ok(slot) => dependencies.push((name, slot)),
                Err(actual) => boot_log_line(&format!(
                    "static AOT slot for {name} at {base:#x}+{size:#x} unavailable (got {actual:#x})"
                )),
            }
        }
    }
    {
        use std::io::Write;
        let child_stdio_mode = std::env::var_os("PORT_CHILD_STDIO").is_some_and(|v| v == "1");
        let child_log_stderr = std::env::var_os("PORT_CHILD_LOG_STDERR").is_some_and(|v| v == "1");
        let mut builder = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"));
        builder.format(move |buf, record| {
            let ts = buf.timestamp_millis();
            let line = format!("[{ts} {:5} {}] {}\n", record.level(), record.target(), record.args());
            if let Some(m) = BOOT_LOG_TEE.get() {
                if let Ok(mut f) = m.lock() {
                    let _ = f.write_all(line.as_bytes());
                }
            }
            if child_stdio_mode && !child_log_stderr {
                return Ok(());
            }
            buf.write_all(line.as_bytes())
        });
        let _ = builder.try_init();
    }
    if let Ok(cur_exe) = std::env::current_exe() {
        w::process::set_runner_exe(cur_exe);
    }
    w::process::init_trusted_host_env();
    w::process::lock_trusted_runner();
    w::process::init_exit_code_channel();
    // Exact translated counts disable cross-tier chaining. Reserve that cost
    // for explicit diagnostics, even when we automatically write a boot report.
    if args.report_json.is_some() {
        x86_runtime::emu::enable_translated_accounting();
    }
    let packaged_report = || {
        let exe = std::env::current_exe().ok()?;
        if !embedded_host && !exe.parent()?.ends_with("Contents/MacOS") {
            return None;
        }
        Some(BOOT_LOG_PATH.get()?.with_extension("boot.json"))
    };
    if let Some(rpath) = args.report_json.clone().or_else(packaged_report) {
        boot_report::configure(
            rpath,
            args.exe.clone(),
            args.game_dir.display().to_string(),
            args.manifest_path.as_ref().map(|p| p.display().to_string()),
        );
    }
    if args.aot_pcmap {
        x86_runtime::pc_map::enable_pcmap_emit();
    }
    let fb_path = args.frame_breakdown.clone().or_else(|| {
        let raw = port_manifest::knobs::get_str("PORT_FRAME_BREAKDOWN");
        let trimmed = raw.trim();
        (!trimmed.is_empty()).then(|| std::path::PathBuf::from(trimmed))
    });
    if let Some(fb_path) = fb_path {
        let range = match args.frame_breakdown_range {
            Some(r) => r,
            None => {
                let raw = port_manifest::knobs::get_str("PORT_FRAME_BREAKDOWN_RANGE");
                frame_breakdown::FrameRange::parse(&raw).map_err(usage_err)?
            }
        };
        let pc_hz = args.frame_breakdown_pc_hz.unwrap_or_else(|| {
            let raw = port_manifest::knobs::get_str("PORT_FRAME_BREAKDOWN_PC_HZ");
            raw.trim().parse::<u64>().unwrap_or(0)
        });
        frame_breakdown::configure(
            fb_path,
            range,
            pc_hz,
            args.exe.clone(),
            args.game_dir.display().to_string(),
            args.manifest_path.as_ref().map(|p| p.display().to_string()),
        );
    }
    if child_process_mode && x86_runtime::emu::disk_aot_disabled() {
        log::info!(
            "port-runner: child-process mode — disk-sourced native AOT caches and dylibs disabled (using in-memory translator)"
        );
    }
    raise_fd_limit();

    x86_runtime::exe::set_gs_reader(w::teb::gs_read);
    #[cfg(not(target_arch = "x86_64"))]
    if let Some((ts, te)) = crate::builtin_image::host_text_range() {
        x86_runtime::exe::set_host_text_range(ts, te);
    }
    w::set_guest_dispatcher(x86_runtime::exe::call_va8);
    #[cfg(target_arch = "aarch64")]
    w::set_guest_context_runner(x86_runtime::emu::emu_run_thread);
    w::set_guest_wide_dispatcher(|addr, [a, b, c, d, e, f, g, h, i, j, k, l]| unsafe {
        // Publish a fresh stack-argument window instead of inheriting the
        // stack slots of the Win32 function that invoked the callback.
        x86_runtime::exe::call_va12(addr, a, b, c, d, e, f, g, h, i, j, k, l)
    });
    w::set_guest13_dispatcher(x86_runtime::exe::call_va13);
    w::set_guest_xmm_dispatcher(x86_runtime::simd_ops::call_va8_xmm);
    w::set_native_va_registrar(x86_runtime::exe::register_native_address);
    w::set_incoming_rsp_reader(x86_runtime::emu::peek_incoming_rsp);
    w::set_unregistered_host_text_checker(x86_runtime::exe::is_unregistered_host_text);
    // No guest runs during startup. Publish all verified host functions
    // in a single dispatch generation, excluding builtin data exports.
    x86_runtime::exe::register_native_addresses(
        w::builtin_dlls().iter().flat_map(|d| d.exports).filter_map(|e| {
            let p = e.ptr.0 as usize;
            crate::builtin_image::is_host_code(p).then_some((p as u64, p))
        }),
    );

    #[cfg(target_arch = "x86_64")]
    {
        let leaf7 = std::arch::x86_64::__cpuid_count(7, 0);
        log::info!(
            "port-runner: arch=x86_64 Rosetta={} AVX2={} ROSETTA_ADVERTISE_AVX={:?}",
            translated(),
            leaf7.ebx & (1 << 5) != 0,
            std::env::var("ROSETTA_ADVERTISE_AVX").ok()
        );
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        log::info!(
            "port-runner: arch={} Rosetta={} (native Apple Silicon)",
            std::env::consts::ARCH,
            translated()
        );
    }

    let exe_stem = std::path::Path::new(&args.exe)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Game")
        .to_string();
    let display_name = manifest
        .as_ref()
        .and_then(|m| m.name.clone())
        .or_else(|| {
            plugin_defaults
                .map(|d| d.app_name.to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| exe_stem.clone());
    let bookmark_key = manifest
        .as_ref()
        .and_then(|m| m.id.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| exe_stem.to_ascii_lowercase());
    let interactive_gui = !args.no_run
        && !args.json
        && !args.prewarm_aot
        && !args.prewarm_shaders
        && !args.ops_report
        && !args.list_exports
        && args.call_export.is_none()
        && args.timeout_secs.is_none()
        && args.max_frames.is_none()
        && !args.diff_test
        && !args.audio_harness
        && !child_process_mode
        && std::env::var_os("PORT_HEADLESS").map_or(true, |v| v != "1")
        && std::env::var_os("AW2_HEADLESS").map_or(true, |v| v != "1");
    let (game_dir, exe_host, _game_dir_access) = resolve_game_dir_and_exe_with_access(
        &args,
        &bookmark_key,
        &display_name,
        interactive_gui,
    )?;
    boot_report::update_target(
        exe_host.display().to_string(),
        game_dir.display().to_string(),
        args.manifest_path.as_ref().map(|p| p.display().to_string()),
    );
    frame_breakdown::update_target(
        exe_host.display().to_string(),
        game_dir.display().to_string(),
        args.manifest_path.as_ref().map(|p| p.display().to_string()),
    );
    let game_win_dir = manifest
        .as_ref()
        .and_then(|m| m.win_dir.clone())
        .unwrap_or_else(|| format!("C:\\Games\\{exe_stem}"));
    let computer_name = manifest
        .as_ref()
        .and_then(|m| m.computer_name.clone())
        .or_else(|| {
            plugin_defaults
                .map(|d| d.computer_name.to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "WIN64PORT".into());
    let log_dir_name = manifest
        .as_ref()
        .and_then(|m| m.log_dir.clone())
        .or_else(|| {
            plugin_defaults
                .map(|d| d.log_dir.to_string())
                .filter(|s| !s.is_empty())
        })
        .unwrap_or_else(|| "Translator".into());
    let legacy_remedy_migration = manifest
        .as_ref()
        .and_then(|m| m.legacy_remedy_migration)
        .or_else(|| plugin_defaults.map(|d| d.legacy_remedy_migration))
        .unwrap_or(false);
    let v8_jitless = manifest
        .as_ref()
        .and_then(|m| m.v8_jitless)
        .or_else(|| plugin_defaults.map(|d| d.v8_jitless))
        .unwrap_or(false);
    let upscaler = port_manifest::knobs::resolve_upscaler_mode(args.upscaler, manifest.as_ref())
        .map_err(usage_err)?;
    if upscaler != port_manifest::UpscalerMode::Temporal {
        log::info!("port-runner: upscaler mode = {upscaler}");
    }
    w::config::set_app_config(w::config::AppConfig {
        app_name: display_name,
        computer_name,
        log_dir_name,
        legacy_remedy_migration,
        upscaler,
    });
    let env_override = builtin_override_spec(&args);
    let plugin_dll_routes = plugin_defaults.map_or(&[][..], |d| d.dll_routes);
    let routing = match &manifest {
        Some(m) => m.routing_table(plugin_dll_routes, env_override.as_deref()),
        None => port_manifest::GameManifest::default()
            .routing_table(plugin_dll_routes, env_override.as_deref()),
    };
    let live_run = is_live_run(&args);
    if let Some(m) = &manifest {
        w::middleware::configure_from_manifest(m);
        let base_dir = manifest_dir.as_deref().unwrap_or(&game_dir);
        configure_manifest_native_modules(m, base_dir, &routing, child_process_mode, live_run);
    }
    if let Some(p) = plugin {
        p.on_pre_load();
    }
    live_ctl::install();
    let _translator_root = setup_filesystem(&game_dir, &game_win_dir, &args)?;
    #[cfg(all(feature = "cli", target_os = "macos"))]
    if live_run && !child_process_mode {
        if let Some(m) = &manifest {
            pspc::configure(m, &routing, &game_dir, &_translator_root);
        }
    }
    let (default_exe, default_cwd) = guest_launch_paths(
        &game_dir,
        &exe_host,
        &game_win_dir,
        manifest
            .as_ref()
            .filter(|_| !child_process_mode)
            .and_then(|m| m.working_dir.as_deref()),
    )?;
    if let Some(child_cwd) = std::env::var("PORT_CHILD_CWD").ok().filter(|s| !s.is_empty()) {
        w::path::set_cwd(&child_cwd);
    } else {
        w::path::set_cwd(&default_cwd);
    }
    std::env::remove_var("PORT_CHILD_CWD");

    // Process-wide Windows state.
    let exe_win = std::env::var("PORT_CHILD_EXE_WIN")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or(default_exe);
    std::env::remove_var("PORT_CHILD_EXE_WIN");
    let cmdline = if let Some(c) = std::env::var("PORT_CHILD_CMDLINE").ok().filter(|s| !s.is_empty()) {
        c
    } else {
        let mut c = format!("\"{exe_win}\"");
        for a in &args.game_args {
            if a.contains(' ') {
                c.push_str(&format!(" \"{a}\""));
            } else {
                c.push(' ');
                c.push_str(a);
            }
        }
        c
    };
    std::env::remove_var("PORT_CHILD_CMDLINE");
    w::process::init(w::process::ProcessConfig { exe_path: exe_win.clone(), cmdline: cmdline.clone() });
    if let Ok(encoded_env) = std::env::var("PORT_CHILD_ENV") {
        std::env::remove_var("PORT_CHILD_ENV");
        if let Some(vars) = w::process::decode_env_list(&encoded_env) {
            w::process::replace_env(vars);
        } else {
            w::process::init_env(&[]);
        }
    } else {
        let vars = manifest.as_ref().map(guest_launch_env).unwrap_or_default();
        w::process::init_env(&vars);
    }
    let cwd_for_peb = format!("{}\\", w::path::cwd().trim_end_matches('\\'));
    let environment = w::process::peb_environment()
        .ok_or_else(|| anyhow::anyhow!("allocating the guest process environment"))?;
    unsafe { w::teb::set_process_parameters(&exe_win, &cmdline, &cwd_for_peb, environment) };
    w::teb::map_kuser_shared_data();

    let l = loader::init_with_routing(
        game_dir.clone(),
        game_win_dir.clone(),
        args.trace,
        routing,
        v8_jitless,
    );
    if let Some(slot) = exe_reservation {
        l.adopt_aot_slot(&norm, slot);
    }
    for (name, slot) in dependencies {
        l.adopt_aot_slot(&name, slot);
    }
    signals::install_handlers();
    if live_run {
        w::hitch::start_watchdog();
    }
    register_emu_profiler();

    // Map the target PE (.exe or .dll) and, recursively, all statically imported DLLs.
    let pe_data = std::fs::read(&exe_host)?;
    if args.prewarm_aot {
        let non_pe32_plus_reason = match pe_image::probe_pe_arch_bytes(&pe_data) {
            pe_image::PeArchProbe::Amd64Pe32Plus => None,
            pe_image::PeArchProbe::WrongArch(err) => Some(err.to_string()),
            pe_image::PeArchProbe::NotPe => Some("not a PE32+ image".to_string()),
        };
        if let Some(reason) = non_pe32_plus_reason {
            log::warn!(
                "prewarm: skipping non-PE32+ target {} ({reason})",
                exe_host.display()
            );
            let reports = vec![x86_runtime::emu::AotPrewarmReport {
                module: norm,
                roots: 0,
                blocks: 0,
                code_bytes: 0,
                cache_path: None,
                skipped_reason: Some(reason),
            }];
            emit_prewarm_aot_output(&args, &reports);
            return Ok(());
        }
    }
    #[cfg(feature = "cli")]
    let mut ops_report_json: Option<port_factory::json_output::JsonValue> = None;
    if args.ops_report {
        #[cfg(feature = "cli")]
        {
            let prof = port_factory::scanner::scan_pe_bytes(&norm, &pe_data)?;
            if args.json {
                ops_report_json = Some(port_factory::json_output::binary_profile_json(&prof, 8));
            } else {
                print!("{}", port_factory::scanner::format_profile_report(&prof, 8));
            }
        }
        #[cfg(not(feature = "cli"))]
        {
            bail!("--ops-report requires building `port-loader` with the `cli` feature enabled");
        }
    }
    let t0 = std::time::Instant::now();
    let exe = x86_runtime::emu::exec_mem::with_initial_static_aot(|| {
        if let Some(base) = args.static_exe_base {
            l.load_static_exe(&exe_host, &norm, exe_win.clone(), base)
        } else {
            l.load_pe(&exe_host, &norm, exe_win.clone(), None)
        }
    })?;
    #[cfg(feature = "cli")]
    let load_elapsed_ms = t0.elapsed().as_millis() as u64;
    // fndb symbol tables for symbolize()/crash reports (background parse; skipped in offline prewarm).
    if !args.prewarm_aot && args.emit_static_o.is_none() {
        symbols::preload();
    }
    let pe = pe_image::Pe::parse(&pe_data)?;
    let h = &pe.headers;
    x86_runtime::exe::set_preferred_base(h.image_base, h.size_of_image as u64);
    x86_runtime::exe::set_base(exe.base);
    unsafe { w::teb::set_image_base(exe.base, h.subsystem) };
    w::thread::DEFAULT_STACK_SIZE.store((h.stack_reserve as usize).max(0x10_0000), std::sync::atomic::Ordering::Relaxed);
    let mods = l.modules();
    let pe_mod_count = mods.iter().filter(|m| !m.is_builtin()).count();
    let builtin_mod_count = mods.iter().filter(|m| m.is_builtin()).count();
    log::info!(
        "loaded {} modules ({} PE, {} builtin) in {:?}; {} unresolved imports have trap thunks",
        mods.len(),
        pe_mod_count,
        builtin_mod_count,
        t0.elapsed(),
        l.traps.load(std::sync::atomic::Ordering::Relaxed)
    );

    if args.list_exports {
        let exports = l.export_list(&exe);
        if args.json {
            #[cfg(feature = "cli")]
            {
                use port_factory::json_output::{JsonEnvelope, JsonObj, JsonValue};
                let items: Vec<JsonValue> = exports
                    .into_iter()
                    .map(|(ord, name, addr)| {
                        JsonObj::new()
                            .u64("ordinal", ord as u64)
                            .str("name", name)
                            .str("address", format!("0x{addr:x}"))
                            .str("rva", format!("0x{:x}", addr.saturating_sub(exe.base)))
                            .build()
                    })
                    .collect();
                let data = JsonObj::new()
                    .str("target", norm.clone())
                    .str("base", format!("0x{:x}", exe.base))
                    .usize("exports_count", items.len())
                    .val("exports", JsonValue::Array(items))
                    .build();
                run_limits::write_json_stdout(&JsonEnvelope::ok("port-runner", data).to_json_pretty());
            }
            return Ok(());
        }
        println!("=== Exports of {} ({} entries, base=0x{:x}) ===", norm, exports.len(), exe.base);
        for (ord, name, addr) in exports {
            println!("  #{:<5} 0x{:012x} (rva 0x{:08x})  {}", ord, addr, addr - exe.base, name);
        }
        return Ok(());
    }

    let active_replacements = plugin.and_then(|p| p.replacements());
    if let Some(ref reps) = active_replacements {
        let n = hooks::apply_registry(exe.base, reps)?;
        log::info!("{n} replacement hooks applied");
    } else {
        hooks::init_generic_hooks(exe.base);
        aot_dylib::load_aot_dylibs(&mods);
        log::info!(
            "module {norm} (base=0x{:x}, preferred=0x{:x}): running via hybrid AOT + x86-64 -> ARM64 translator",
            exe.base,
            h.image_base
        );
    }
    if !args.diff_test {
        if let Some(p) = plugin {
            let mut install_fn = |at: usize, end: Option<usize>, target: usize| {
                hooks::install(at, end, target, libc::PROT_READ | libc::PROT_EXEC)
                    .map(|patch| patch.trampoline)
                    .map_err(|e| e.to_string())
            };
            let mut ctx = x86_runtime::game_plugin::GamePostMapContext {
                exe_base: exe.base,
                exe_file: &pe_data,
                preferred_exe_base: h.image_base,
                audio_harness: !args.prewarm_aot && args.emit_static_o.is_none() && args.audio_harness,
                install_hook: &mut install_fn,
            };
            // Run plugin post-map hooks before validating or emitting static/disk
            // AOT so registered native VA overrides match between offline object
            // emission and runtime static-route checks.
            p.on_post_map(&mut ctx).map_err(anyhow::Error::msg)?;
        }
    }
    #[cfg(target_arch = "aarch64")]
    x86_runtime::emu::exec_mem::validate_static_aot_routes();
    let prewarm_mode = args.prewarm_aot || args.emit_static_o.is_some();
    if prewarm_mode {
        let bundled = l.prewarm_map_bundled_plugins(&exe_host, manifest.as_ref());
        if !bundled.is_empty() {
            log::info!(
                "prewarm: mapped {} bundled plugin(s) without running TLS/DllMain",
                bundled.len()
            );
        }
    } else if !args.no_run && !args.list_exports && !args.ops_report && !args.diff_test {
        let reserved = l.reserve_bundled_plugin_aot_slots(&exe_host, manifest.as_ref());
        if reserved > 0 {
            log::info!(
                "loader: reserved {reserved} cached AOT virtual address slot(s) for bundled plugins"
            );
        }
    }
    if let Some(ref out_dir) = args.emit_static_o {
        #[cfg(target_arch = "aarch64")]
        {
            use x86_runtime::emu::static_macho::{
                emit_macho_object_from_aot_file, MachoPlatform,
            };
            let plat = MachoPlatform::parse(&args.static_platform).ok_or_else(|| {
                anyhow::anyhow!(
                    "invalid --static-platform {:?} (expected ios, ios-sim, or macos)",
                    args.static_platform
                )
            })?;
            std::fs::create_dir_all(out_dir)?;
            let prewarm_reports = x86_runtime::emu::aot_prewarm_all_mapped(args.aot_max_funcs);
            print_aot_prewarm_summary(&prewarm_reports);
            let mut obj_reports = Vec::new();
            let mut names = std::collections::HashSet::new();
            for r in &prewarm_reports {
                let Some(ref aot_path) = r.cache_path else {
                    continue;
                };
                let safe_stem: String = r
                    .module
                    .chars()
                    .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' })
                    .collect();
                if !names.insert(safe_stem.to_ascii_lowercase()) {
                    bail!("--emit-static-o: duplicate object name for {}", r.module);
                }
                let obj_path = out_dir.join(format!("{safe_stem}.aot.o"));
                let rep = emit_macho_object_from_aot_file(aot_path, &obj_path, plat)
                    .map_err(anyhow::Error::msg)?;
                obj_reports.push(rep);
            }
            if let Some(ref stage) = temp_static_aot_stage {
                let _ = std::fs::remove_dir_all(stage);
            }
            print_static_macho_summary(&obj_reports);
            if obj_reports.is_empty() {
                bail!("--emit-static-o: no modules produced static Mach-O objects");
            }
            return Ok(());
        }
        #[cfg(not(target_arch = "aarch64"))]
        {
            let _ = (out_dir, temp_static_aot_stage);
            bail!("--emit-static-o requires an aarch64 host");
        }
    }
    if args.prewarm_aot {
        let reports = x86_runtime::emu::aot_prewarm_all_mapped(args.aot_max_funcs);
        emit_prewarm_aot_output(&args, &reports);
        return Ok(());
    }
    if args.diff_test {
        let (pass, fail) = hooks::run_difftests(active_replacements.as_ref());
        let code = if fail == 0 {
            run_limits::exit_codes::OK
        } else {
            run_limits::exit_codes::VERIFICATION_FAILED
        };
        if args.json {
            #[cfg(feature = "cli")]
            {
                use port_factory::json_output::{JsonEnvelope, JsonObj};
                let data = JsonObj::new()
                    .usize("passed", pass)
                    .usize("failed", fail)
                    .build();
                let err_msg = (fail > 0).then(|| format!("{fail} differential test(s) failed"));
                run_limits::write_json_stdout(
                    &JsonEnvelope::with_status("port-runner", code, data, err_msg).to_json_pretty(),
                );
            }
            std::process::exit(code);
        }
        log::info!("--diff-test: {pass} passed, {fail} failed");
        std::process::exit(code);
    }
    hooks::apply_probes(exe.base)?;
    hooks::start_reporter();

    aw2_debug_image_mapped(exe.base, exe.size);

    if args.no_run {
        let u = l.unresolved.lock().unwrap();
        let mut per: std::collections::BTreeMap<String, Vec<String>> = Default::default();
        for s in u.iter() {
            if let Some((d, n)) = s.split_once('!') {
                per.entry(d.to_string()).or_default().push(n.to_string());
            } else {
                per.entry("unknown".to_string()).or_default().push(s.clone());
            }
        }
        let unresolved_count: usize = per.values().map(Vec::len).sum();
        let code = if unresolved_count > 0 {
            run_limits::exit_codes::UNRESOLVED_IMPORTS
        } else {
            run_limits::exit_codes::OK
        };
        boot_report::write_report_with_override(Some(("no_run", "")), Some(code as u32));
        if args.json {
            #[cfg(feature = "cli")]
            {
                use port_factory::json_output::{port_runner_no_run_data_json, JsonEnvelope};
                let data = port_runner_no_run_data_json(
                    &norm,
                    exe.base,
                    h.image_base,
                    mods.len(),
                    pe_mod_count,
                    builtin_mod_count,
                    load_elapsed_ms,
                    &per,
                    ops_report_json,
                );
                let err_msg = (unresolved_count > 0).then(|| {
                    format!("{unresolved_count} unresolved static import(s) across {} DLL(s)", per.len())
                });
                run_limits::write_json_stdout(
                    &JsonEnvelope::with_status("port-runner", code, data, err_msg).to_json_pretty(),
                );
            }
            if code != run_limits::exit_codes::OK {
                std::process::exit(code);
            }
            return Ok(());
        }
        for (d, ns) in &per {
            log::info!("unresolved {d} ({}): {}", ns.len(), ns.join(" "));
        }
        log::info!("--no-run: not executing");
        if unresolved_count > 0 {
            log::error!(
                "--no-run: {unresolved_count} unresolved static import(s) across {} DLL(s); exiting with code {code}",
                per.len()
            );
            std::process::exit(code);
        }
        return Ok(());
    }

    // Install `--max-frames` / `--timeout-secs` / `--json` bounded-run controller
    // before spawning any Windows guest thread.
    if args.max_frames.is_some() || args.timeout_secs.is_some() || args.json {
        run_limits::install(run_limits::RunLimitsConfig {
            target_exe: norm.clone(),
            max_frames: args.max_frames,
            timeout_secs: args.timeout_secs,
            json_mode: args.json,
        });
        run_limits::start_timeout_watchdog();
    }

    // Everything Windows-side runs on a Windows thread whose stack size comes
    // from the PE header: DLL init (dependency order), exe TLS callbacks, entry.
    let stack = (h.stack_reserve as usize).max(0x20_0000);
    // AppKit must own the process main thread on macOS: set up NSApplication before
    // any Windows code or native first-launch shader progress UI runs
    // (no-op with PORT_HEADLESS=1 / AW2_HEADLESS=1, and skipped when UIKit already
    // owns the main thread in embedded iOS host mode).
    if !embedded_host {
        w::macos::init_main_thread();
    }

    // On first launch on a new Mac or after a macOS update (0 cached MTL4Archives for this
    // GPU+OS build), compile any recorded shader/PSO manifests in parallel before starting
    // the Windows entry point — showing a native macOS progress window in GUI launches so
    // double-clicked `.app` bundles never look frozen during first-time shader compilation.
    if args.call_export.is_none() {
        shader_prewarm::run_cold_device_prewarm()?;
    }
    if let Some(export_spec) = args.call_export.clone() {
        let call_args = args.game_args.clone();
        let exe_mod = exe.clone();
        log::info!("starting initial thread for --call-export {export_spec:?} (stack 0x{stack:x})");
        let th = w::thread::spawn(
            Box::new(move || {
                let l = loader::get();
                if !l.run_pending_init(true) {
                    log::error!("DLL initialization failed");
                    w::process::exit_process(0xC000_0142);
                }
                let Some(fn_addr) = l.resolve_export(&exe_mod, &export_spec) else {
                    log::error!("export {export_spec:?} not found in {}", exe_mod.name);
                    w::process::exit_process(2);
                };
                let mut gpr = [0u64; 8];
                let mut c_strings: Vec<std::ffi::CString> = Vec::new();
                for (i, raw) in call_args.iter().take(8).enumerate() {
                    if let Some(s) = raw.strip_prefix("s:") {
                        let cs = std::ffi::CString::new(s).unwrap_or_default();
                        gpr[i] = cs.as_ptr() as u64;
                        c_strings.push(cs);
                    } else if let Some(hex) = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) {
                        gpr[i] = u64::from_str_radix(hex, 16).unwrap_or(0);
                    } else if let Ok(v) = raw.parse::<u64>() {
                        gpr[i] = v;
                    } else if let Ok(v) = raw.parse::<i64>() {
                        gpr[i] = v as u64;
                    } else {
                        let cs = std::ffi::CString::new(raw.as_str()).unwrap_or_default();
                        gpr[i] = cs.as_ptr() as u64;
                        c_strings.push(cs);
                    }
                }
                log::info!(
                    "calling {}!{} @0x{:x} with args=[0x{:x}, 0x{:x}, 0x{:x}, 0x{:x}]",
                    exe_mod.name,
                    export_spec,
                    fn_addr,
                    gpr[0],
                    gpr[1],
                    gpr[2],
                    gpr[3],
                );
                let t_call = std::time::Instant::now();
                let ret = unsafe {
                    x86_runtime::exe::call_va8(
                        fn_addr as u64,
                        gpr[0],
                        gpr[1],
                        gpr[2],
                        gpr[3],
                        gpr[4],
                        gpr[5],
                        gpr[6],
                        gpr[7],
                    )
                };
                let elapsed = t_call.elapsed();
                drop(c_strings);
                let cstr_preview = try_preview_cstr(ret as usize);
                if let Some(s) = cstr_preview {
                    println!(
                        "{}!{} returned 0x{:x} ({} / {:?}) in {:?}",
                        exe_mod.name, export_spec, ret, ret, s, elapsed
                    );
                } else {
                    println!(
                        "{}!{} returned 0x{:x} (u64={} i64={}) in {:?}",
                        exe_mod.name, export_spec, ret, ret, ret as i64, elapsed
                    );
                }
                w::process::exit_process(0)
            }),
            stack,
            false,
            true,
        )?;
        let code = w::macos::run_main_loop(&|| th.exit_code());
        w::process::exit_process(code);
    }

    log::info!("starting initial thread (stack 0x{stack:x})");
    let th = w::thread::spawn(
        Box::new(|| {
            let l = loader::get();
            if !l.run_pending_init(true) {
                log::error!("DLL initialization failed");
                w::process::exit_process(0xC000_0142); // STATUS_DLL_INIT_FAILED
            }
            let code = l.run_exe();
            log::info!("entry point returned {code}");
            w::process::exit_process(code)
        }),
        stack,
        false,
        true,
    )?;
    if embedded_host {
        // Embedded host (iOS UIApplication): UIKit owns the main thread; wait on this
        // background boot thread until the initial Windows thread finishes.
        let code = loop {
            if let Some(c) = th.exit_code() {
                break c;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        };
        log::info!("port-ios: Windows process exited with code {code}");
        w::process::record_exit_code(code);
        w::process::run_exit_hooks();
        return Ok(());
    }
    // The main thread now runs the AppKit event loop until the Windows
    // process exits (ExitProcess usually ends the process before that).
    let code = w::macos::run_main_loop(&|| th.exit_code());
    w::process::exit_process(code);
}

fn try_preview_cstr(addr: usize) -> Option<String> {
    use win32_rt::kernel32::memory::{query, MEM_COMMIT, PAGE_NOACCESS};
    let is_readable = |a: usize| -> bool {
        query(a).is_some_and(|m| m.state == MEM_COMMIT && m.protect != 0 && m.protect != PAGE_NOACCESS)
    };
    if addr < 0x10000 || !is_readable(addr) {
        return None;
    }
    let mut bytes = Vec::new();
    for i in 0..128usize {
        if !is_readable(addr + i) {
            return None;
        }
        let b = unsafe { *((addr + i) as *const u8) };
        if b == 0 {
            break;
        }
        if !(0x20..=0x7E).contains(&b) {
            return None;
        }
        bytes.push(b);
    }
    if bytes.is_empty() {
        None
    } else {
        String::from_utf8(bytes).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_guest_launch_paths_and_environment() {
        let root = std::env::temp_dir().join(format!("guest-launch-{}", std::process::id()));
        std::fs::create_dir_all(root.join("Bin/Win64")).unwrap();
        let exe = root.join("Bin/Win64/Game.exe");
        let paths = |cwd| guest_launch_paths(&root, &exe, r"C:\Games\Test", cwd);
        assert_eq!(
            paths(None).unwrap(),
            (
                r"C:\Games\Test\Bin\Win64\Game.exe".into(),
                r"C:\Games\Test\Bin\Win64".into()
            )
        );
        assert_eq!(paths(Some(".")).unwrap().1, r"C:\Games\Test");
        assert_eq!(paths(Some("Bin")).unwrap().1, r"C:\Games\Test\Bin");
        assert!(paths(Some("..")).is_err());
        std::fs::remove_dir_all(root).unwrap();
        let m = port_manifest::GameManifest::parse(
            r#"[launch_env]
            "GameLocale"   = "en-US"
            PORT_MANIFEST = "wrong"
            GAME_TOKEN = "wrong"
            Dyld_Insert_Libraries = "wrong"
            PORT_AOT_DIR = "wrong"
            PORT_SHADER_CACHE = "wrong"
            TRANSLATOR_HOME = "wrong"
            METAL_IRCONVERTER_DYLIB = "wrong"
        "#,
        );
        assert_eq!(
            guest_launch_env(&m),
            [("GameLocale".into(), "en-US".into())]
        );
    }

    #[test]
    fn parse_prewarm_aot_flags() {
        let a = parse_args_from(
            [
                "--pe",
                "/tmp/game/sample.dll",
                "--prewarm-aot",
                "--aot-max-funcs",
                "128",
                "--aot-dir",
                "/tmp/aot-cache",
            ]
            .into_iter()
            .map(String::from),
        );
        assert!(a.prewarm_aot);
        assert_eq!(a.aot_max_funcs, 128);
        assert_eq!(a.aot_dir, Some(std::path::PathBuf::from("/tmp/aot-cache")));
        assert_eq!(a.pe_path, Some(std::path::PathBuf::from("/tmp/game/sample.dll")));
        assert_eq!(a.game_dir, std::path::PathBuf::from("/tmp/game"));
        assert_eq!(a.exe, "sample.dll");
    }

    #[test]
    fn parse_prewarm_shaders_flag() {
        let a = parse_args_from(
            [
                "--prewarm-shaders",
                "--pso-manifest",
                "/tmp/pso_manifest",
                "--verify-pso-cache",
                "--prewarm-jobs",
                "6",
            ]
            .into_iter()
            .map(String::from),
        );
        assert!(a.prewarm_shaders);
        assert!(a.verify_pso_cache);
        assert_eq!(
            a.pso_manifest_dirs,
            vec![std::path::PathBuf::from("/tmp/pso_manifest")]
        );
        assert_eq!(a.prewarm_jobs, Some(6));
        assert!(!a.prewarm_aot);
    }

    #[test]
    fn parse_report_json_flag() {
        let a = parse_args_from(
            ["--pe", "/tmp/game/app.exe", "--report-json", "/tmp/report.json"]
                .into_iter()
                .map(String::from),
        );
        assert_eq!(a.report_json, Some(std::path::PathBuf::from("/tmp/report.json")));
    }

    #[test]
    fn parse_frame_breakdown_flags() {
        let a = parse_args_from(
            [
                "--pe",
                "/tmp/game/app.exe",
                "--frame-breakdown",
                "/tmp/fb.json",
                "--frame-breakdown-range",
                "100..400",
                "--frame-breakdown-pc-hz",
                "125",
                "--aot-pcmap",
            ]
            .into_iter()
            .map(String::from),
        );
        assert_eq!(a.frame_breakdown, Some(std::path::PathBuf::from("/tmp/fb.json")));
        assert_eq!(
            a.frame_breakdown_range,
            Some(frame_breakdown::FrameRange { start: 100, end_exclusive: Some(400) })
        );
        assert_eq!(a.frame_breakdown_pc_hz, Some(125));
        assert!(a.aot_pcmap);
    }

    #[test]
    fn parse_static_macho_flags() {
        let a = parse_args_from(
            [
                "--pe",
                "/tmp/game/sample.dll",
                "--emit-static-o",
                "/tmp/ios-aot",
                "--static-platform",
                "ios-sim",
            ]
            .into_iter()
            .map(String::from),
        );
        assert_eq!(a.emit_static_o, Some(std::path::PathBuf::from("/tmp/ios-aot")));
        assert_eq!(a.static_platform, "ios-sim");

        let b = parse_args_from(
            [
                "--aot-to-o",
                "/tmp/sample.aot",
                "--out",
                "/tmp/sample.aot.o",
                "--static-platform",
                "macos",
            ]
            .into_iter()
            .map(String::from),
        );
        assert_eq!(b.aot_to_o, Some(std::path::PathBuf::from("/tmp/sample.aot")));
        assert_eq!(b.out_path, Some(std::path::PathBuf::from("/tmp/sample.aot.o")));
        assert_eq!(b.static_platform, "macos");
    }

    #[test]
    fn static_exe_base_requires_explicit_macos_object_build() {
        let parse = |args: &[&str]| try_parse_args_from(args.iter().map(|s| s.to_string()));
        let build = ["--emit-static-o", "out", "--static-platform", "macos"];
        let with = |value| parse(&[&build[..], &["--static-exe-base", value]].concat());
        assert_eq!(with("0x8140000000").unwrap().static_exe_base, Some(0x81_4000_0000));
        assert_eq!(parse(&build).unwrap().static_exe_base, None);
        for bad in ["0", "0x", "0x10000", "0x100000001", "0x800000000000", "804000000", "0x+100000000"] {
            assert!(with(bad).is_err(), "{bad}");
        }
        let option = ["--static-exe-base", "0x8140000000"];
        for invalid in [
            &[][..],
            &["--emit-static-o", "out"],
            &["--emit-static-o", "out", "--static-platform", "ios-sim"],
            &["--aot-to-o", "input", "--static-platform", "macos"],
            &["--emit-static-o", "out", "--static-platform", "macos", "--aot-to-o", "file"],
            &["--emit-static-o", "out", "--static-platform", "macos", "--static-exe-base", "0x8140000000"],
        ] {
            assert!(parse(&[invalid, &option].concat()).is_err());
        }
    }

    #[test]
    fn parse_no_game_hooks_and_legacy_alias() {
        let a = parse_args_from(["--no-game-hooks"].into_iter().map(String::from));
        assert!(a.no_game_hooks);
        let b = parse_args_from(["--no-aw2-hooks"].into_iter().map(String::from));
        assert!(b.no_game_hooks);
        let c = parse_args_from(["--no-builtin-overrides"].into_iter().map(String::from));
        assert!(c.no_builtin_overrides);
        assert!(!c.no_game_hooks);
    }

    #[test]
    fn parse_knobs_flags() {
        let a = parse_args_from(["--knobs"].into_iter().map(String::from));
        assert!(a.knobs);
        assert!(!a.json);
        let b = parse_args_from(
            ["--knobs", "--json", "--manifest", "games/overwatch/game.toml"]
                .into_iter()
                .map(String::from),
        );
        assert!(b.knobs);
        assert!(b.json);
        assert_eq!(
            b.manifest_path,
            Some(std::path::PathBuf::from("games/overwatch/game.toml"))
        );
    }

    #[test]
    fn bridge_port_env_vars_populates_legacy_aliases() {
        let prev_port = std::env::var_os("PORT_AOT_DIR");
        let prev_legacy = std::env::var_os("AW2_DLL_AOT_DIR");
        std::env::set_var("PORT_AOT_DIR", "/tmp/port-bridge-aot");
        std::env::remove_var("AW2_DLL_AOT_DIR");
        bridge_port_env_vars();
        assert_eq!(
            std::env::var_os("AW2_DLL_AOT_DIR"),
            Some(std::ffi::OsString::from("/tmp/port-bridge-aot"))
        );
        match prev_port {
            Some(v) => std::env::set_var("PORT_AOT_DIR", v),
            None => std::env::remove_var("PORT_AOT_DIR"),
        }
        match prev_legacy {
            Some(v) => std::env::set_var("AW2_DLL_AOT_DIR", v),
            None => std::env::remove_var("AW2_DLL_AOT_DIR"),
        }
    }

    #[test]
    fn parse_fail_on_unimpl_op_flags_and_resolution() {
        let def = parse_args_from(std::iter::empty::<String>());
        assert_eq!(def.fail_on_unimpl_op, None);
        let on = parse_args_from(["--fail-on-unimpl-op"].into_iter().map(String::from));
        assert_eq!(on.fail_on_unimpl_op, Some(true));
        let off = parse_args_from(["--no-fail-on-unimpl-op"].into_iter().map(String::from));
        assert_eq!(off.fail_on_unimpl_op, Some(false));

        // Precedence: CLI flag > PORT_FAIL_ON_UNIMPL_OP env > bring-up default
        assert!(resolve_fail_on_unimpl_op(None, None, true));
        assert!(!resolve_fail_on_unimpl_op(None, None, false));
        assert!(!resolve_fail_on_unimpl_op(None, Some("0"), true));
        assert!(resolve_fail_on_unimpl_op(None, Some("1"), false));
        assert!(resolve_fail_on_unimpl_op(Some(true), Some("0"), false));
        assert!(!resolve_fail_on_unimpl_op(Some(false), Some("1"), true));
    }

    #[test]
    fn parse_json_and_run_limit_flags() {
        let a = try_parse_args_from(
            [
                "--pe",
                "/tmp/game/app.exe",
                "--json",
                "--timeout-secs",
                "12.5",
                "--max-frames",
                "60",
            ]
            .into_iter()
            .map(String::from),
        )
        .unwrap();
        assert!(a.json);
        assert_eq!(a.timeout_secs, Some(12.5));
        assert_eq!(a.max_frames, Some(60));

        // Reject 0 / negative / non-numeric values as usage errors.
        assert!(try_parse_args_from(["--timeout-secs", "0"].into_iter().map(String::from)).is_err());
        assert!(
            try_parse_args_from(["--timeout-secs", "-5"].into_iter().map(String::from)).is_err()
        );
        assert!(
            try_parse_args_from(["--timeout-secs", "nan"].into_iter().map(String::from)).is_err()
        );
        assert!(try_parse_args_from(["--max-frames", "0"].into_iter().map(String::from)).is_err());
        assert!(try_parse_args_from(["--max-frames", "abc"].into_iter().map(String::from)).is_err());
    }

    #[test]
    fn parse_upscaler_cli_flag_and_startup_precedence() {
        let _guard = EnvRestore::capture(&[
            "PORT_UPSCALER",
            "PORT_METALFX",
            "AW2_METALFX",
            "PORT_METALFX_TEMPORAL",
            "AW2_METALFX_TEMPORAL",
        ]);
        for k in [
            "PORT_UPSCALER",
            "PORT_METALFX",
            "AW2_METALFX",
            "PORT_METALFX_TEMPORAL",
            "AW2_METALFX_TEMPORAL",
        ] {
            std::env::remove_var(k);
        }

        assert_eq!(parse_args_from(std::iter::empty::<String>()).upscaler, None);
        assert_eq!(
            try_parse_args_from(["--upscaler", "temporal"].into_iter().map(String::from))
                .unwrap()
                .upscaler,
            Some(port_manifest::UpscalerMode::Temporal)
        );
        assert_eq!(
            try_parse_args_from(["--upscaler", "SPATIAL"].into_iter().map(String::from))
                .unwrap()
                .upscaler,
            Some(port_manifest::UpscalerMode::Spatial)
        );
        assert_eq!(
            try_parse_args_from(["--upscaler", "off"].into_iter().map(String::from))
                .unwrap()
                .upscaler,
            Some(port_manifest::UpscalerMode::Off)
        );
        assert!(try_parse_args_from(["--upscaler", "bogus"].into_iter().map(String::from)).is_err());
        assert!(try_parse_args_from(["--upscaler"].into_iter().map(String::from)).is_err());

        // CLI --upscaler beats manifest [runtime] upscaler and process env.
        std::env::set_var("PORT_METALFX", "0");
        let manifest = port_manifest::GameManifest::parse("[runtime]\nupscaler = \"off\"\n");
        let mut args = try_parse_args_from(
            ["--upscaler", "spatial"].into_iter().map(String::from),
        )
        .unwrap();
        let _ = apply_startup_manifest_knobs(&mut args, Some(&manifest), None, false)
            .expect("apply_startup_manifest_knobs");
        assert_eq!(std::env::var("PORT_UPSCALER").as_deref(), Ok("spatial"));
        assert_eq!(std::env::var("PORT_METALFX").as_deref(), Ok("1"));
        assert_eq!(std::env::var("PORT_METALFX_TEMPORAL").as_deref(), Ok("0"));
        assert_eq!(
            port_manifest::knobs::resolve_upscaler_mode(args.upscaler, Some(&manifest)).unwrap(),
            port_manifest::UpscalerMode::Spatial
        );
    }

    struct EnvRestore(Vec<(&'static str, Option<std::ffi::OsString>)>);
    impl EnvRestore {
        fn capture(keys: &[&'static str]) -> Self {
            Self(keys.iter().map(|&k| (k, std::env::var_os(k))).collect())
        }
    }
    impl Drop for EnvRestore {
        fn drop(&mut self) {
            for (k, v) in &self.0 {
                match v {
                    Some(val) => std::env::set_var(k, val),
                    None => std::env::remove_var(k),
                }
            }
            let _ = port_manifest::knobs::apply_manifest_and_aliases(None);
        }
    }

    #[test]
    fn manifest_knobs_apply_before_game_dir_and_audio_harness() {
        let _guard = EnvRestore::capture(&[
            "PORT_GAME_DIR",
            "AW2_GAME_DIR",
            "PORT_AUDIO_HARNESS",
            "AW2_AUDIO_HARNESS",
        ]);
        for k in [
            "PORT_GAME_DIR",
            "AW2_GAME_DIR",
            "PORT_AUDIO_HARNESS",
            "AW2_AUDIO_HARNESS",
        ] {
            std::env::remove_var(k);
        }

        let mut manifest = port_manifest::GameManifest::default();
        manifest
            .knobs
            .insert("PORT_GAME_DIR".to_string(), "/tmp/manifest-game-dir".to_string());
        manifest
            .knobs
            .insert("PORT_AUDIO_HARNESS".to_string(), "1".to_string());

        let mut args = parse_args_from(std::iter::empty::<String>());
        assert!(!args.audio_harness);
        assert_ne!(args.game_dir, std::path::PathBuf::from("/tmp/manifest-game-dir"));

        let stage = apply_startup_manifest_knobs(&mut args, Some(&manifest), None, false)
            .expect("apply_startup_manifest_knobs");
        assert!(stage.is_none());
        assert_eq!(args.game_dir, std::path::PathBuf::from("/tmp/manifest-game-dir"));
        assert!(args.audio_harness);

        // Explicit --game-dir CLI flag must still beat game.toml [knobs] PORT_GAME_DIR.
        std::env::remove_var("PORT_GAME_DIR");
        std::env::remove_var("AW2_GAME_DIR");
        let mut explicit = parse_args_from(
            ["--game-dir", "/tmp/cli-game-dir"]
                .into_iter()
                .map(String::from),
        );
        apply_startup_manifest_knobs(&mut explicit, Some(&manifest), None, false)
            .expect("apply_startup_manifest_knobs explicit");
        assert_eq!(explicit.game_dir, std::path::PathBuf::from("/tmp/cli-game-dir"));
    }

    #[test]
    fn emit_static_o_enables_static_got_and_production_knobs() {
        let _guard = EnvRestore::capture(&[
            "PORT_JIT_FAST_NAN",
            "PORT_JIT_BUDGET_LIGHT",
            "PORT_JIT_OPT",
            "PORT_AOT_OPT",
            "PORT_JIT_PLAINCALL",
            "AW2_JIT_PLAINCALL",
            "PORT_JIT_STATIC_GOT",
            "PORT_JIT_LSE2_TRAP",
            "PORT_HEADLESS",
            "AW2_HEADLESS",
            "PORT_AOT_DIR",
            "AW2_DLL_AOT_DIR",
        ]);
        for k in [
            "PORT_JIT_FAST_NAN",
            "PORT_JIT_BUDGET_LIGHT",
            "PORT_JIT_OPT",
            "PORT_AOT_OPT",
            "PORT_JIT_PLAINCALL",
            "AW2_JIT_PLAINCALL",
            "PORT_JIT_STATIC_GOT",
            "PORT_JIT_LSE2_TRAP",
            "PORT_HEADLESS",
            "AW2_HEADLESS",
            "PORT_AOT_DIR",
            "AW2_DLL_AOT_DIR",
        ] {
            std::env::remove_var(k);
        }

        let out_dir = std::env::temp_dir().join(format!(
            "port-loader-static-o-knobs-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&out_dir);
        std::fs::create_dir_all(&out_dir).expect("create temp out_dir");

        let mut manifest = port_manifest::GameManifest::default();
        manifest
            .knobs
            .insert("PORT_JIT_PLAINCALL".to_string(), "1".to_string());
        manifest
            .knobs
            .insert("AW2_JIT_PLAINCALL".to_string(), "1".to_string());
        manifest
            .knobs
            .insert("PORT_JIT_STATIC_GOT".to_string(), "0".to_string());
        manifest
            .knobs
            .insert("PORT_JIT_LSE2_TRAP".to_string(), "1".to_string());

        // Also verify inherited env cannot disable PORT_JIT_STATIC_GOT or enable PORT_JIT_LSE2_TRAP.
        std::env::set_var("PORT_JIT_STATIC_GOT", "0");
        std::env::set_var("PORT_JIT_LSE2_TRAP", "1");

        let mut args = parse_args_from(
            ["--emit-static-o", out_dir.to_str().unwrap()]
                .into_iter()
                .map(String::from),
        );
        let stage = apply_startup_manifest_knobs(&mut args, Some(&manifest), None, false)
            .expect("apply_startup_manifest_knobs --emit-static-o");
        assert!(stage.is_some());
        assert_eq!(std::env::var("PORT_JIT_FAST_NAN").as_deref(), Ok("1"));
        assert_eq!(std::env::var("PORT_JIT_BUDGET_LIGHT").as_deref(), Ok("1"));
        assert_eq!(std::env::var("PORT_JIT_OPT").as_deref(), Ok("15"));
        assert_eq!(std::env::var("PORT_AOT_OPT").as_deref(), Ok("1"));
        assert_eq!(std::env::var("PORT_JIT_PLAINCALL").as_deref(), Ok("1"));
        assert_eq!(std::env::var("AW2_JIT_PLAINCALL").as_deref(), Ok("1"));
        assert_eq!(std::env::var("PORT_JIT_STATIC_GOT").as_deref(), Ok("1"));
        assert_eq!(std::env::var("PORT_JIT_LSE2_TRAP").as_deref(), Ok("0"));
        assert_eq!(std::env::var("PORT_HEADLESS").as_deref(), Ok("1"));
        assert_eq!(std::env::var("AW2_HEADLESS").as_deref(), Ok("1"));

        std::env::set_var("PORT_JIT_OPT", "4");
        std::env::set_var("PORT_JIT_FAST_NAN", "0");
        std::env::set_var("PORT_JIT_BUDGET_LIGHT", "0");
        std::env::remove_var("PORT_AOT_OPT");
        manifest.knobs.insert("PORT_AOT_OPT".into(), "0".into());
        apply_startup_manifest_knobs(&mut args, Some(&manifest), None, false).unwrap();
        assert_eq!(std::env::var("PORT_JIT_OPT").as_deref(), Ok("4"));
        assert_eq!(std::env::var("PORT_JIT_FAST_NAN").as_deref(), Ok("0"));
        assert_eq!(std::env::var("PORT_JIT_BUDGET_LIGHT").as_deref(), Ok("0"));
        assert_eq!(std::env::var("PORT_AOT_OPT").as_deref(), Ok("0"));
        assert_eq!(std::env::var("PORT_JIT_STATIC_GOT").as_deref(), Ok("1"));
        assert_eq!(std::env::var("PORT_JIT_LSE2_TRAP").as_deref(), Ok("0"));

        let _ = std::fs::remove_dir_all(&out_dir);
    }

    #[test]
    fn target_manifest_native_module_forwards_with_exe_rd_wr_unaligned_struct() {
        let dir = std::env::temp_dir().join(format!(
            "port-loader-native-mod-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");

        let c_src = r#"
#include <stdint.h>
typedef struct {
    uint32_t a;
    uint64_t b;
} Pair;
uint64_t pair_mix(const Pair *in_p, Pair *out_p) {
    if (!in_p || !out_p) return 0;
    out_p->a = in_p->a + 7;
    out_p->b = in_p->b * 3;
    return (uint64_t)out_p->a + out_p->b;
}
double scale_f32(uint32_t id, float factor, double bias) {
    return ((double)id) * ((double)factor) + bias;
}
"#;
        let src_path = dir.join("pair_mix.c");
        let dylib_path = dir.join("libpair_mix.dylib");
        std::fs::write(&src_path, c_src).expect("write fixture C source");
        let status = std::process::Command::new("cc")
            .args(["-dynamiclib", "-O2"])
            .arg(&src_path)
            .arg("-o")
            .arg(&dylib_path)
            .status()
            .expect("invoke cc");
        assert!(status.success(), "cc failed compiling pair_mix fixture");

        let toml = r#"
[app]
id = "loader-native-mod-test"

[native_modules."loader_pair_fixture.dll"]
path = "libpair_mix.dylib"
exports = ["PairMix -> pair_mix"]
"#;
        let manifest = target::TargetManifest::parse(toml);
        let routing = manifest.routing_table(&[], None);
        assert!(routing.is_builtin_override("loader_pair_fixture.dll"));

        let bindings = win32_rt::DllRegistry::register_native_modules_from_manifest(&manifest, &dir);
        assert_eq!(bindings.len(), 1);
        assert!(bindings[0].loaded_module().is_some());

        let ptr = win32_rt::DllRegistry::lookup("loader_pair_fixture.dll", "PairMix")
            .expect("PairMix exported via DllRegistry");

        #[repr(C)]
        #[derive(Clone, Copy, Default)]
        struct Pair {
            a: u32,
            b: u64,
        }

        // Write input and read output at deliberately misaligned guest offsets via x86_runtime::exe::{rd, wr}.
        let mut raw_in = [0u8; std::mem::size_of::<Pair>() + 8];
        let mut raw_out = [0u8; std::mem::size_of::<Pair>() + 8];
        let guest_in_addr = raw_in.as_mut_ptr() as usize + 1;
        let guest_out_addr = raw_out.as_mut_ptr() as usize + 3;

        unsafe {
            x86_runtime::exe::wr(guest_in_addr, Pair { a: 5, b: 100 });
            let in_aligned: Pair = x86_runtime::exe::rd(guest_in_addr);
            let mut out_aligned = Pair::default();
            #[cfg(target_arch = "x86_64")]
            let f: unsafe extern "win64" fn(u64, u64, u64, u64, u64, u64, u64, u64) -> u64 =
                std::mem::transmute(ptr);
            #[cfg(not(target_arch = "x86_64"))]
            let f: unsafe extern "C" fn(u64, u64, u64, u64, u64, u64, u64, u64) -> u64 =
                std::mem::transmute(ptr);
            let ret = f(
                &in_aligned as *const Pair as u64,
                &mut out_aligned as *mut Pair as u64,
                0,
                0,
                0,
                0,
                0,
                0,
            );
            x86_runtime::exe::wr(guest_out_addr, out_aligned);
            let final_out: Pair = x86_runtime::exe::rd(guest_out_addr);
            assert_eq!(final_out.a, 12);
            assert_eq!(final_out.b, 300);
            assert_eq!(ret, 312);
        }

        // End-to-end mixed int+float Win64 <-> AAPCS64 call through win64_bridge! +
        // x86_runtime::emu::call_host_with_xmm (real guest-to-host XMM register path).
        #[cfg(target_arch = "aarch64")]
        {
            use std::sync::atomic::Ordering;
            let sym_ptr = bindings[0]
                .loaded_module()
                .unwrap()
                .symbol_raw("scale_f32")
                .expect("resolve scale_f32");
            NATIVE_MOD_SCALE_PTR.store(sym_ptr as usize, Ordering::Release);

            let entry = win32_rt::bridge_entry!(native_mod_scale_wrapper) as usize;
            let mut gpr = [0u64; 8];
            gpr[0] = 10; // slot 1 (RCX): id = 10
            let xmm_in: [u128; 4] = [
                0,
                (2.5f32.to_bits() as u64) as u128, // slot 2 (XMM1): factor = 2.5f32
                1.25f64.to_bits() as u128,         // slot 3 (XMM2): bias = 1.25f64
                0,
            ];
            let (_x0, d0) = unsafe {
                x86_runtime::emu::call_host_with_xmm(entry, gpr, xmm_in, [0; 8])
            };
            let got = f64::from_bits(d0 as u64);
            assert!((got - 26.25).abs() < 1e-9, "expected 26.25, got {got}");
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_arch = "aarch64")]
    static NATIVE_MOD_SCALE_PTR: std::sync::atomic::AtomicUsize =
        std::sync::atomic::AtomicUsize::new(0);

    #[cfg(target_arch = "aarch64")]
    unsafe extern "C" fn native_mod_scale_wrapper(id: u32, factor: f32, bias: f64) -> f64 {
        let f: unsafe extern "C" fn(u32, f32, f64) -> f64 =
            std::mem::transmute(NATIVE_MOD_SCALE_PTR.load(std::sync::atomic::Ordering::Acquire));
        f(id, factor, bias)
    }

    #[cfg(target_arch = "aarch64")]
    win32_rt::win64_bridge!(fn native_mod_scale_wrapper(u32, f32, f64) -> f64);

    #[test]
    fn target_manifest_native_module_disabled_in_child_process_mode() {
        let dir = std::env::temp_dir().join(format!(
            "port-loader-native-mod-child-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let game_sub = dir.join("Game");
        std::fs::create_dir_all(&game_sub).expect("create temp game subdir");

        let marker_path = dir.join("ctor_ran.marker");
        let c_src = format!(
            r#"
#include <stdio.h>
#include <stdint.h>
__attribute__((constructor)) static void bad_init(void) {{
    FILE *f = fopen({:?}, "w");
    if (f) {{ fputs("ran", f); fclose(f); }}
}}
uint64_t child_noop(void) {{ return 1; }}
"#,
            marker_path.to_string_lossy()
        );
        let src_path = dir.join("child_ctor.c");
        let dylib_path = game_sub.join("libchild_ctor.dylib");
        std::fs::write(&src_path, c_src).expect("write fixture C source");
        let status = std::process::Command::new("cc")
            .args(["-dynamiclib", "-O2"])
            .arg(&src_path)
            .arg("-o")
            .arg(&dylib_path)
            .status()
            .expect("invoke cc");
        assert!(status.success(), "cc failed compiling child_ctor fixture");

        let toml = r#"
[app]
id = "loader-native-mod-child-test"

[native_modules."child_disabled_fixture.dll"]
path = "Game/libchild_ctor.dylib"
exports = ["ChildNoop -> child_noop"]
"#;
        let manifest = target::TargetManifest::parse(toml);
        let routing = manifest.routing_table(&[], None);
        // Offline / map-only modes must never dlopen native modules even when routing authorizes them.
        for offline_args in [
            vec!["--no-run"],
            vec!["--prewarm-aot"],
            vec!["--prewarm-shaders"],
            vec!["--emit-static-o", "/tmp/out"],
            vec!["--list-exports"],
            vec!["--diff-test"],
            vec!["--audio-harness"],
        ] {
            let parsed = parse_args_from(offline_args.into_iter().map(String::from));
            assert!(!is_live_run(&parsed));
        }
        assert!(is_live_run(&parse_args_from(std::iter::empty::<String>())));
        let b_offline = configure_manifest_native_modules(&manifest, &dir, &routing, false, false);
        assert!(b_offline.is_empty(), "offline mode must skip native module dlopen");
        assert!(
            !marker_path.exists(),
            "dylib constructor must never execute in offline/non-live mode"
        );

        let bindings = configure_manifest_native_modules(&manifest, &dir, &routing, true, true);
        assert_eq!(bindings.len(), 1);
        assert!(
            bindings[0].loaded_module().is_none(),
            "child-process mode must never dlopen disk-sourced native modules"
        );
        assert!(
            !marker_path.exists(),
            "dylib constructor must never execute in child-process mode"
        );
        assert!(win32_rt::DllRegistry::find_builtin("child_disabled_fixture.dll").is_none());
        assert!(win32_rt::DllRegistry::lookup("child_disabled_fixture.dll", "ChildNoop").is_none());
        assert!(
            win32_rt::path::is_protected_host_write(&dylib_path),
            "configured native module path must be protected against guest writes"
        );
        assert!(
            win32_rt::path::is_protected_host_remove_or_rename(&dylib_path),
            "configured native module path must be protected against guest renames/removal"
        );
        // Sibling guest files inside Game/ remain writable.
        assert!(!win32_rt::path::is_protected_host_write(&game_sub.join("save.dat")));

        // Also verify parent-process launch honors disabled / guest-only / --no-builtin-overrides
        // routes BEFORE calling dlopen (constructor must never run).
        let toml_routes = r#"
[app]
id = "loader-native-mod-route-test"

[dlls]
"route_disabled_fixture.dll" = "disabled"
"route_guest_only_fixture.dll" = "guest-only"

[native_modules."route_disabled_fixture.dll"]
path = "Game/libchild_ctor.dylib"
exports = ["ChildNoop -> child_noop"]

[native_modules."route_guest_only_fixture.dll"]
path = "Game/libchild_ctor.dylib"
exports = ["ChildNoop -> child_noop"]

[native_modules."route_env_blocked_fixture.dll"]
path = "Game/libchild_ctor.dylib"
exports = ["ChildNoop -> child_noop"]
"#;
        let m_routes = target::TargetManifest::parse(toml_routes);
        // With --no-builtin-overrides (env_override = Some("0")), ALL three are blocked before dlopen.
        let r_no_overrides = m_routes.routing_table(&[], Some("0"));
        let b_none =
            configure_manifest_native_modules(&m_routes, &dir, &r_no_overrides, false, true);
        assert!(b_none.is_empty(), "--no-builtin-overrides must skip all native modules");
        assert!(
            !marker_path.exists(),
            "dylib constructor must not run when --no-builtin-overrides is active"
        );
        assert!(win32_rt::DllRegistry::find_builtin("route_disabled_fixture.dll").is_none());
        assert!(win32_rt::DllRegistry::find_builtin("route_guest_only_fixture.dll").is_none());
        assert!(win32_rt::DllRegistry::find_builtin("route_env_blocked_fixture.dll").is_none());

        // Without env override, disabled & guest-only stay blocked before dlopen while an
        // authorized route is permitted.
        let r_default = m_routes.routing_table(&[], None);
        assert!(!route_authorizes_native_module(&r_default, "route_disabled_fixture.dll"));
        assert!(!route_authorizes_native_module(&r_default, "route_guest_only_fixture.dll"));
        assert!(route_authorizes_native_module(&r_default, "route_env_blocked_fixture.dll"));

        let mut m_only_blocked = m_routes.clone();
        m_only_blocked
            .native_modules
            .remove("route_env_blocked_fixture.dll");
        let r_only_blocked = m_only_blocked.routing_table(&[], None);
        let b_blocked = configure_manifest_native_modules(
            &m_only_blocked,
            &dir,
            &r_only_blocked,
            false,
            true,
        );
        assert!(
            b_blocked.is_empty(),
            "disabled and guest-only native modules must not be loaded"
        );
        assert!(
            !marker_path.exists(),
            "dylib constructor must not run for disabled or guest-only routes"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn resolve_game_dir_activates_persisted_security_scoped_bookmark() {
        let dir = std::env::temp_dir().join(format!(
            "port-loader-bookmark-resolve-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let translator = dir.join("Translator");
        let game_dir = dir.join("ExternalGame");
        std::fs::create_dir_all(&translator).unwrap();
        std::fs::create_dir_all(&game_dir).unwrap();
        let exe_path = game_dir.join("Sample.exe");
        std::fs::write(&exe_path, b"MZ").unwrap();

        win32_rt::macos::bookmarks::save_persisted_bookmark(
            &translator,
            "sample-bookmark-test",
            &game_dir,
            true,
        )
        .expect("save persisted bookmark");

        // When no explicit --game-dir is given, resolver loads the persisted bookmark and
        // returns an active SecurityScopedAccess guard pointing at the canonical external dir.
        let args = parse_args_from(
            [
                "--exe",
                "Sample.exe",
                "--drive-c",
                translator.to_str().unwrap(),
            ]
            .into_iter()
            .map(String::from),
        );
        let (resolved_dir, resolved_exe, access) = resolve_game_dir_and_exe_with_access(
            &args,
            "sample-bookmark-test",
            "Sample Game",
            false,
        )
        .expect("resolve via persisted bookmark");
        let canon_game = std::fs::canonicalize(&game_dir).unwrap();
        assert_eq!(std::fs::canonicalize(&resolved_dir).unwrap(), canon_game);
        assert_eq!(
            std::fs::canonicalize(&resolved_exe).unwrap(),
            canon_game.join("Sample.exe")
        );
        let guard = access.expect("expected active SecurityScopedAccess guard");
        assert_eq!(std::fs::canonicalize(guard.path()).unwrap(), canon_game);
        drop(guard);

        // When --game-dir points at a different explicit folder, the bookmark for the first
        // folder is not misapplied to the unrelated path.
        let other_dir = dir.join("OtherGame");
        std::fs::create_dir_all(&other_dir).unwrap();
        let other_exe = other_dir.join("Sample.exe");
        std::fs::write(&other_exe, b"MZ").unwrap();
        let explicit_args = parse_args_from(
            [
                "--game-dir",
                other_dir.to_str().unwrap(),
                "--exe",
                "Sample.exe",
                "--drive-c",
                translator.to_str().unwrap(),
            ]
            .into_iter()
            .map(String::from),
        );
        let (res_other_dir, res_other_exe, other_access) = resolve_game_dir_and_exe_with_access(
            &explicit_args,
            "sample-bookmark-test",
            "Sample Game",
            false,
        )
        .expect("resolve explicit other dir");
        assert_eq!(res_other_dir, std::fs::canonicalize(&other_dir).unwrap());
        assert_eq!(res_other_exe, std::fs::canonicalize(&other_exe).unwrap());
        assert!(other_access.is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_game_dir_preserves_explicit_root_when_pe_is_nested() {
        let dir = std::env::temp_dir().join(format!(
            "port-loader-nested-pe-root-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let translator = dir.join("Translator");
        let game_root = dir.join("Game");
        let nested_bin_dir = game_root.join("Binaries").join("Win64");
        std::fs::create_dir_all(&translator).unwrap();
        std::fs::create_dir_all(&nested_bin_dir).unwrap();
        let nested_exe = nested_bin_dir.join("NestedGame.exe");
        std::fs::write(&nested_exe, b"MZ").unwrap();
        let canon_game_root = std::fs::canonicalize(&game_root).unwrap();
        let canon_nested_bin = std::fs::canonicalize(&nested_bin_dir).unwrap();
        let canon_nested_exe = std::fs::canonicalize(&nested_exe).unwrap();

        // 1. Both --game-dir and --pe supplied (--game-dir before --pe, matching bundle launcher):
        //    explicit game root must be preserved (and canonicalized) rather than replaced with Binaries/Win64.
        let both_args = parse_args_from(
            [
                "--game-dir",
                game_root.to_str().unwrap(),
                "--pe",
                nested_exe.to_str().unwrap(),
                "--drive-c",
                translator.to_str().unwrap(),
            ]
            .into_iter()
            .map(String::from),
        );
        let (dir_both, exe_both, _) = resolve_game_dir_and_exe_with_access(
            &both_args,
            "nested-pe-test",
            "Nested Game",
            false,
        )
        .expect("resolve with both --game-dir and --pe");
        assert_eq!(dir_both, canon_game_root);
        assert_eq!(exe_both, canon_nested_exe);

        // 2. Both --pe and --game-dir supplied in reverse order: explicit game root still preserved.
        let rev_args = parse_args_from(
            [
                "--pe",
                nested_exe.to_str().unwrap(),
                "--game-dir",
                game_root.to_str().unwrap(),
                "--drive-c",
                translator.to_str().unwrap(),
            ]
            .into_iter()
            .map(String::from),
        );
        let (dir_rev, exe_rev, _) = resolve_game_dir_and_exe_with_access(
            &rev_args,
            "nested-pe-test",
            "Nested Game",
            false,
        )
        .expect("resolve with --pe before --game-dir");
        assert_eq!(dir_rev, canon_game_root);
        assert_eq!(exe_rev, canon_nested_exe);

        // 3. Only --pe supplied (no explicit --game-dir): game root is derived from PE's parent.
        let pe_only_args = parse_args_from(
            [
                "--pe",
                nested_exe.to_str().unwrap(),
                "--drive-c",
                translator.to_str().unwrap(),
            ]
            .into_iter()
            .map(String::from),
        );
        let (dir_pe_only, exe_pe_only, _) = resolve_game_dir_and_exe_with_access(
            &pe_only_args,
            "nested-pe-test",
            "Nested Game",
            false,
        )
        .expect("resolve with --pe only");
        assert_eq!(dir_pe_only, canon_nested_bin);
        assert_eq!(exe_pe_only, canon_nested_exe);

        // 4. Symlinked / non-canonical --game-dir and --pe must be canonicalized so plugin
        //    discovery and Win32 mount prefix stripping match canonical host paths.
        #[cfg(unix)]
        {
            let game_link = dir.join("GameLink");
            std::os::unix::fs::symlink(&game_root, &game_link).unwrap();
            let dotted_game_dir = game_link.join("Binaries").join("..");
            let link_pe = game_link.join("Binaries").join("Win64").join("NestedGame.exe");
            let sym_args = parse_args_from(
                [
                    "--game-dir",
                    dotted_game_dir.to_str().unwrap(),
                    "--pe",
                    link_pe.to_str().unwrap(),
                    "--drive-c",
                    translator.to_str().unwrap(),
                ]
                .into_iter()
                .map(String::from),
            );
            let (dir_sym, exe_sym, _) = resolve_game_dir_and_exe_with_access(
                &sym_args,
                "nested-pe-test",
                "Nested Game",
                false,
            )
            .expect("resolve symlinked/dotted --game-dir and --pe");
            assert_eq!(dir_sym, canon_game_root);
            assert_eq!(exe_sym, canon_nested_exe);
        }

        // 5. On macOS, a persisted security-scoped bookmark covering the explicit game root
        //    still preserves and canonicalizes the explicit root and nested PE path.
        #[cfg(target_os = "macos")]
        {
            win32_rt::macos::bookmarks::save_persisted_bookmark(
                &translator,
                "nested-pe-test",
                &game_root,
                true,
            )
            .expect("save persisted bookmark for game root");
            let (dir_bm, exe_bm, _) = resolve_game_dir_and_exe_with_access(
                &both_args,
                "nested-pe-test",
                "Nested Game",
                false,
            )
            .expect("resolve with persisted root bookmark");
            assert_eq!(dir_bm, canon_game_root);
            assert_eq!(exe_bm, canon_nested_exe);
        }

        let _ = std::fs::remove_dir_all(&dir);
    }
}
