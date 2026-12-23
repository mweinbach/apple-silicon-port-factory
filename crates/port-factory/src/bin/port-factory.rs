//! CLI tool (`port-factory` / `cargo opsdb`) for:
//! 1. The `x86-64 -> ARM64` operation translation database (`db/ops_x86_to_arm64.tsv`)
//! 2. The Wine-style Core Windows API mapping database (`db/win32_apis.tsv`)
//! 3. Multi-game / library PE binary compatibility & Win32 import auditing
//! 4. The Generalized Static AOT Compiler (`x86-64 PE -> Native ARM64 Rust`)
//! 5. Scaffolding new ops (`scaffold-op`), new DLL builtins (`scaffold-dll`),
//!    embeddable AOT Rust crates (`aot-crate`), and Windows VFS path routing (`vfs-resolve`)
//! 6. macOS / iOS `.app` & `.ipa` bundling, storage optimization, Steam library management,
//!    and the 5-stage Diagnostic & Verification Toolkit

mod port_factory;

use ::port_factory::json_output::{exit_codes, JsonEnvelope};
use port_factory::{bench, bundle, db, diag, gpu_audit, scan, shader, steam, usage, usage_err, UsageError};

fn canonical_command_name(cmd: &str) -> &str {
    match cmd {
        "aot-prewarm" | "prewarm-aot" => "aot-prewarm",
        "aot-coverage" | "coverage-aot" => "aot-coverage",
        "pc-map" | "pcmap" => "pc-map",
        "frame-report" | "breakdown-report" => "frame-report",
        "pso-prewarm" | "prewarm-pso" | "prewarm-shaders" => "pso-prewarm",
        "aot-static-obj" | "static-aot-obj" => "aot-static-obj",
        "ios-bundle" | "ios-package" | "ios-ipa" => "ios-bundle",
        "optimize-assets" | "storage-opt" | "opt-assets" => "optimize-assets",
        "launcher" | "ui" | "gui" => "launcher",
        "steam-scan" | "steam-library" | "steam-browser" => "steam-scan",
        "steam-download" => "steam-download",
        "steam-port" | "port" => "steam-port",
        "bundles" | "bundle-list" => "bundles",
        "bundle-verify" | "verify-bundle" => "bundle-verify",
        "bundle-export" | "export-bundle" => "bundle-export",
        "game-profiles" | "games-audit" => "game-profiles",
        "app-audit" | "gpu-audit" => "app-audit",
        "dotnet-audit" | "clr-audit" => "dotnet-audit",
        "precompile-shaders" | "shader-precompile" => "precompile-shaders",
        "runtime-audit" | "mxcsr-audit" | "hazard-audit" => "runtime-audit",
        "graphics-audit" | "dx12-audit" => "graphics-audit",
        "audit-game" | "game-audit" => "audit-game",
        "verify-x86" | "x86-verify" => "verify-x86",
        "oracle" | "x86-oracle" => "oracle",
        "bisect-runtime" | "bisect" => "bisect-runtime",
        "live-probe" | "probe" => "live-probe",
        "boot-triage" | "triage" => "boot-triage",
        other => other,
    }
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|s| s == "--") {
        args.remove(0);
    }
    // These build tools and their descendants print diagnostics to stdout.
    // Give them stderr and reserve this process's stdout for the envelope.
    if let Some(command @ ("steam-convert" | "ios-bundle" | "bundle-export")) =
        args.first().map(String::as_str)
    {
        if args.iter().any(|v| v == "--json") && !args.iter().any(|v| v == "--plan") {
            use std::os::fd::AsFd;
            let result = (|| -> std::io::Result<_> {
                std::process::Command::new(std::env::current_exe()?)
                    .args(args.iter().filter(|s| *s != "--json"))
                    .stdout(std::io::stderr().as_fd().try_clone_to_owned()?)
                    .status()
            })();
            let env = match result {
                Ok(status) if status.success() => {
                    JsonEnvelope::ok(command, ::port_factory::json_output::JsonValue::Bool(true))
                }
                Ok(status) => JsonEnvelope::error(
                    command,
                    status.code().unwrap_or(1),
                    format!("{command} failed ({status}). See job log."),
                ),
                Err(err) => JsonEnvelope::error(command, 1, err.to_string()),
            };
            std::process::exit(port_factory::emit_json(&env));
        }
    }
    let roots = port_factory::root_options(&mut args);
    let Some(cmd) = args.first().map(|s| s.as_str()) else {
        usage();
    };
    let rest = &args[1..];
    let want_json = rest.iter().any(|a| a == "--json");
    let canonical = canonical_command_name(cmd);

    let res = roots.and_then(|_| match cmd {
        "check-updates" | "sdk-install-update" | "sdk-refresh-manifest" | "sdk-info" | "sdk-verify" | "setup-check" | "install-msc" => {
            port_factory::runtime_command(cmd, rest)
        }
        "sync" => db::cmd_sync(rest),
        "stats" => db::cmd_stats(rest),
        "list" => db::cmd_list(rest),
        "explain" => db::cmd_explain(rest),
        "scan" => scan::cmd_scan(rest),
        "readiness" => scan::cmd_readiness(rest),
        "isa-coverage" => db::cmd_isa_coverage(rest),
        "win32-sync" => db::cmd_win32_sync(rest),
        "win32-stats" => db::cmd_win32_stats(rest),
        "win32-audit" => scan::cmd_win32_audit(rest),
        "stub-sync" => db::cmd_stub_sync(rest),
        "stub-backlog" => db::cmd_stub_backlog(rest),
        "stub-diff" => db::cmd_stub_diff(rest),
        "report-diff" => db::cmd_report_diff(rest),
        "audit-game" | "game-audit" => scan::cmd_audit_game(rest),
        "aot" => scan::cmd_aot(rest),
        "aot-crate" => scan::cmd_aot_crate(rest),
        "aot-prewarm" | "prewarm-aot" => bundle::cmd_aot_prewarm(rest),
        "aot-coverage" | "coverage-aot" => diag::cmd_aot_coverage(rest),
        "pc-map" | "pcmap" => diag::cmd_pc_map(rest),
        "frame-report" | "breakdown-report" => diag::cmd_frame_report(rest),
        "pso-prewarm" | "prewarm-pso" | "prewarm-shaders" => bundle::cmd_pso_prewarm(rest),
        "aot-static-obj" | "static-aot-obj" => bundle::cmd_aot_static_obj(rest),
        "ios-bundle" | "ios-package" | "ios-ipa" => bundle::cmd_ios_bundle(rest),
        "ios-verify" => bundle::cmd_ios_verify(rest),
        "ios-devices" | "ios-identities" | "ios-install" => bundle::cmd_ios_device(cmd, rest),
        "optimize-assets" | "storage-opt" | "opt-assets" => bundle::cmd_optimize_assets(rest),
        "launcher" | "ui" | "gui" => steam::cmd_launcher(rest),
        "launcher-app" => steam::cmd_launcher_app(rest),
        "steam-setup" => steam::cmd_steam_setup(rest),
        "steam-scan" | "steam-library" | "steam-browser" => steam::cmd_steam_scan(rest),
        "compatibility" => scan::cmd_compatibility(rest),
        "store" => Ok(::port_factory::store::cli(rest)),
        "steam-update" => steam::cmd_steam_update(rest),
        "steam-download" => steam::cmd_steam_download(rest),
        "steam-postinstall" => steam::cmd_steam_postinstall(rest),
        "steam-convert" => steam::cmd_steam_convert(rest),
        "steam-port" | "port" => steam::cmd_steam_port(rest),
        "bundles" | "bundle-list" => bundle::cmd_bundles(rest),
        "bundle-verify" | "verify-bundle" => bundle::cmd_bundle_verify(rest),
        "bundle-export" | "export-bundle" => bundle::cmd_bundle_export(rest),
        "game-profiles" | "games-audit" => db::cmd_game_profiles(rest),
        "app-audit" | "gpu-audit" => scan::cmd_app_audit(rest),
        "dotnet-audit" | "clr-audit" => scan::cmd_dotnet_audit(rest),
        "shader-formats" => db::cmd_shader_formats(rest),
        "estimate-storage" => bundle::estimate(rest),
        "shader-capture-inspect" | "capture-shaders" => bundle::capture(cmd, rest),
        "shader-inspect" => shader::inspect(rest),
        "shader-merge" => shader::merge(rest),
        "shader-convert" => shader::convert(rest),
        "precompile-shaders" | "shader-precompile" => scan::cmd_precompile_shaders(rest),
        "scaffold-op" => db::cmd_scaffold_op(rest),
        "scaffold-dll" => db::cmd_scaffold_dll(rest),
        "vfs-resolve" => db::cmd_vfs_resolve(rest),
        "anticheat-audit" => scan::cmd_anticheat_audit(rest),
        "doctor" => db::cmd_doctor(rest),
        "runtime-audit" | "mxcsr-audit" | "hazard-audit" => diag::cmd_runtime_audit(rest),
        "graphics-audit" | "dx12-audit" => gpu_audit::cmd_graphics_audit(rest),
        "shader-audit" => gpu_audit::cmd_shader_audit(rest),
        "pso-audit" => gpu_audit::cmd_pso_audit(rest),
        "cubin-audit" => gpu_audit::cmd_cubin_audit(rest),
        "frame-audit" => gpu_audit::cmd_frame_audit(rest),
        "verify-x86" | "x86-verify" => diag::cmd_verify_x86(rest),
        "oracle" | "x86-oracle" => diag::cmd_oracle(rest),
        "bisect-runtime" | "bisect" => diag::cmd_bisect_runtime(rest),
        "live-probe" | "probe" => diag::cmd_live_probe(rest),
        "nan-trace" => diag::cmd_nan_trace(rest),
        "boot-triage" | "triage" => diag::cmd_boot_triage(rest),
        "bench" | "benchmark" => bench::cmd_bench(rest),
        "-h" | "--help" | "help" => usage(),
        other => Err(usage_err(format!("unknown subcommand {other:?}"))),
    });

    match res {
        Ok(code) => std::process::exit(code),
        Err(err) => {
            let code = if err.downcast_ref::<UsageError>().is_some() {
                exit_codes::USAGE_ERROR
            } else if cmd == "sdk-verify" {
                exit_codes::VERIFICATION_FAILED
            } else {
                exit_codes::RUNTIME_ERROR
            };
            if want_json {
                let env = JsonEnvelope::error(canonical, code, format!("{err:#}"));
                println!("{}", env.to_json_pretty());
            } else {
                eprintln!("Error: {err:#}");
            }
            std::process::exit(code);
        }
    }
}
