//! Shared CLI helpers, default paths, usage output, and subcommand module grouping
//! for the `port-factory` (`cargo opsdb`) binary.

pub mod bench;
pub mod bundle;
pub mod db;
pub mod diag;
pub mod gpu_audit;
pub mod scan;
pub mod shader;
pub mod steam;

use anyhow::Result;
use port_factory::json_output::{exit_codes, JsonEnvelope};
use port_factory::runtime_sdk;
use std::path::PathBuf;

pub const DEFAULT_OPS_TSV: &str = "db/ops_x86_to_arm64.tsv";
pub const DEFAULT_ISA_COVERAGE_TSV: &str = "db/isa_coverage.tsv";
pub const DEFAULT_PROFILES_TSV: &str = "db/ops_profiles.tsv";
pub const DEFAULT_WIN32_TSV: &str = "db/win32_apis.tsv";
pub const DEFAULT_STUB_INVENTORY_TSV: &str = "db/stub_inventory.tsv";
pub const DEFAULT_STUB_BACKLOG_MD: &str = "docs/stub-backlog.md";
pub const DEFAULT_SHADER_FORMATS_TSV: &str = "db/shader_formats.tsv";
pub const DEFAULT_GAME_PROFILES_TSV: &str = "db/game_profiles.tsv";
pub const DEFAULT_STEAM_BROWSER_HTML: &str = "out/steam_library_browser.html";

/// Error wrapper for invalid CLI arguments / missing required inputs (maps to exit code 2).
#[derive(Debug)]
pub struct UsageError(pub String);

impl std::fmt::Display for UsageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for UsageError {}

pub fn usage_err(msg: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(UsageError(msg.into()))
}

/// Print a versioned [`JsonEnvelope`] to stdout and return its canonical exit code.
pub fn emit_json(env: &JsonEnvelope) -> i32 {
    println!("{}", env.to_json_pretty());
    env.exit_code
}

pub fn usage() -> ! {
    eprintln!(
        "usage: port-factory <command> [args...]\n\
         \n\
         Global output option (all audit, verify, inspect, and stats commands):\n\
           --json                               Emit stable schema v1 JSON envelope on stdout\n\
         \n\
         x86-64 -> ARM64 Ops Database Commands:\n\
           sync [--tsv PATH]                    Export canonical x86-64 -> ARM64 ops catalog to TSV\n\
           sdk-info | setup-check [--runtime-sdk DIR] [--json]\n\
           sdk-verify | sdk-refresh-manifest DIR [--json]\n\
           check-updates [--manifest-url HTTPS | --manifest-file PATH] [--app-version VERSION] [--runtime-sdk DIR] [--json]\n\
           sdk-install-update --archive FILE --sha256 HEX [--dest DIR] [--json]\n\
           install-msc PKG [--dest DIR] [--json]   Optional MSC reference tool\n\
           stats [--json]                       Print summary statistics of the x86-64 -> ARM64 database\n\
           list [--category CAT] [--search STR] List translated op families and their ARM64 patterns\n\
           explain <MNEMONIC_OR_ID>             Show full x86-64 -> ARM64 translation recipe & semantics\n\
           isa-coverage [--sync] [--tsv PATH] [--json]\n\
                                                Exhaustive 64-bit iced-x86 ISA coverage ledger by CpuidFeature & family\n\
           readiness <PE_OR_GAME_DIR> [--json]  Rank x86 dispatch gaps and Win32 imports per PE\n\
           scan <PE_FILE_OR_DIR...> [--record] [--top N] [--json]\n\
                                                Scan .exe/.dll binaries for ARM64 coverage & op mix\n\
         \n\
         Wine-Style Core Windows API Database Commands:\n\
           win32-sync [--tsv PATH]              Export canonical Win32 DLL & API mapping catalog to TSV\n\
           win32-stats [--search STR] [--json]  Print summary statistics of mapped Windows DLLs & APIs\n\
           win32-audit <PE_FILE_OR_DIR...> [--json]\n\
                                                Audit PE imports against the Win32 API database (exit 3 if unresolved)\n\
           stub-sync [--tsv PATH] [--backlog]   Export checked-in stub inventory (`db/stub_inventory.tsv`) & optional backlog\n\
           stub-backlog [--write] [--out PATH]  Generate `docs/stub-backlog.md` collecting `docs/stub-backlog.d/*.md`\n\
           stub-diff <BEFORE.json> <AFTER.json> Diff two runtime stub snapshots (or boot report JSONs)\n\
           report-diff <BEFORE.json> <AFTER.json> Diff two `port-runner --report-json` boot reports\n\
           compatibility <PATH_OR_APP_ID> [--store steam|epic] [--capture DIR] [--boot-report FILE] [--runtime-sdk DIR] [--json]\n\
           audit-game <GAME_DIR_OR_PE> [--exe EXE] [--init-manifest [PATH]] [--force] [--record] [--id ID] [--name NAME] [--json]\n\
                                                Single-pass game readiness audit (imports by impl_kind, graphics API, anti-tamper, AOT coverage) & pre-filled game.toml\n\
         \n\
         Generalized Static AOT & Embedding Commands:\n\
           aot <PE_FILE> [--out PATH.rs] [--max-fns N]\n\
                                                Statically AOT-compile an x86-64 .exe/.dll to native Rust\n\
           aot-crate <PE_FILE> --out <DIR> [--name CRATE]\n\
                                                Generate a standalone, zero-dependency embeddable Rust crate\n\
           aot-prewarm [PE_FILE] [--manifest FILE] [--game-dir DIR] [--aot-dir DIR] [--max-funcs N] [--aot-pcmap] [--with-pso-prewarm [--pso-manifest DIR] [--verify]]\n\
                                                Offline-precompile relocatable ARM64 .aot block caches (and optional .pcmap sidecars / Metal 4 PSOs) via port-runner\n\
           aot-coverage [PE_OR_GAME_DIR...] [--report-json FILE] [--frame-breakdown FILE] [--aot-dir DIR] [--only SUBSTR] [--max-residuals N] [--strict] [--strict-arm64] [--json]\n\
                                                Report per-module static AOT-mapped % + grouped residuals and runtime AOT-hit % + fallback/JIT residuals\n\
           pc-map --aot FILE.aot [--pe FILE.exe] [--site 0xRVA:hot+0xOFF]... [--pc-sample FILE.txt] [--module SUBSTR] [--top N] [--json]\n\
                                                Resolve native AOT PC offsets to guest instruction RVAs/forms (opt-in .pcmap sidecar or backward-compatible verified re-translation)\n\
           frame-report <BREAKDOWN.json> [--pso-manifest DIR [--scene NAME] [--cs-shortlist FILE]] [--frame N] [--top N] [--json]\n\
                                                Inspect correlated CPU/GPU/pipeline timings and optionally join verified portable recipes to rank replay captures\n\
           pso-prewarm [GAME_DIR_OR_APP] [--manifest FILE] [--pso-manifest DIR] [--shader-manifest DIR] [--shader-cache DIR] [--pso-cache DIR] [--jobs N] [--verify | --verify-only] [--inspect [--verify-blobs]] [--export-bundle DIR_OR_APP] [--json]\n\
           pso-prewarm --sm13-libraries-only [--pso-manifest DIR] [--shader-manifest DIR] --export-bundle DIR [--json] (uses PORT_SHADER_TARGET)\n\
                                                Inspect, export, offline-prewarm portable PsoManifest recipes into MTL4Archive, and verify 100% archive hits\n\
           aot-static-obj [PE_OR_AOT] --out <DIR_OR_O> [--platform ios|ios-sim|macos] [--manifest FILE] [--game-dir DIR] [--max-funcs N]\n\
                                                Compile PE or v5 .aot into Apple-signed ARM64 Mach-O .aot.o object(s) (zero MAP_JIT)\n\
           shader-capture-inspect [APP_OR_CACHE | --shader-manifest DIR --pso-manifest DIR] [--json]\n\
           capture-shaders <APP_OR_TOML> [--out DIR] [--json]\n\
           estimate-storage GAME_DIR [--out PATH] [--profile full|balanced|compact] [--device ID] [--json]\n\
           ios-bundle <PE_OR_DIR_OR_TOML> [--ios-staticlib FILE] [--plan --json] [--profile full|balanced|compact] [--from-mac-capture PATH] [--gpu-family apple7|apple8|apple9] [--moltenvk PATH] --out <PATH.app|PATH.ipa> [--target device|sim] [--title NAME] [--bundle-id ID] [--exe NAME] [--manifest FILE] [--debug|--release] [--deployment-target 26.0] [--team ID] [--device ID] [--install] [--launch] [--memory-entitlements] [--allow-adhoc] [--no-static-aot] [--aot-max-funcs N] [--extra-aot-obj FILE.o] [--no-precompile-shaders] [--shader-manifest DIR] [--pso-manifest DIR] [--bundle-shader-cache [DIR]] [--optimize-storage none|lossless|high|compact] [--hevc-videos] [--no-hevc-videos] [--video-max-height N] [--video-bitrate KBPS] [--max-tex-dim N] [--strip-unused-dlls] [--keep-lang CODE] [--strip-dlc] [--opt-jobs N] [--opt-dry-run] [--sign ID] [--provisioning-profile FILE] [--xcode-project]\n\
                                                One-command iOS / iOS Simulator .app or .ipa packager with signed static .aot.o, Tier-1 shaders & optional storage optimization\n\
                                                For native cache-only shaders pass --deployment-target 26.0 and --shader-manifest DIR and/or --pso-manifest DIR (Compute, Graphics, Mesh, SM1-3 and OpenGL recipes)\n\
           ios-devices [--json]\n\
           ios-identities [--json]\n\
           ios-install <PATH.app> --device ID [--launch] [--bundle-id ID] [--json]\n\
           ios-verify <PATH.app|PATH.ipa> [--allow-adhoc] [--json]\n\
                                                Verify an iOS .app bundle or .ipa archive (exit 4 on failure)\n\
           optimize-assets <SRC_DIR> --out <DST_DIR> [--profile lossless|high|compact] [--manifest FILE] [--hevc-videos] [--no-hevc-videos] [--video-max-height N] [--video-bitrate KBPS] [--max-tex-dim N] [--strip-unused-dlls] [--keep-lang CODE] [--strip-dlc] [--jobs N] [--dry-run]\n\
                                                Optimize any Windows game directory for Apple Silicon / iOS storage (HEVC Bink2, DDS mip cap, DLL strip, game repacker)\n\
         \n\
         Steam & PC Game Library Launcher, Downloader & One-Click .app Converter:\n\
           launcher [--port PORT] [--no-open] [--workspace DIR] (development only)\n\
                                                Start interactive local Launcher UI (manage Steam, convert .app, copy to SSD)\n\
           launcher-app [--out PATH.app]        Build double-clickable `out/apps/ASPF.app` launcher bundle\n\
           steam-setup [--dir DIR]              Install/verify native Apple Silicon SteamRE/DepotDownloader\n\
           steam-scan [--html PATH] [--open] [--json]\n\
                                                Scan macOS Steam, CrossOver Steam, Heroic & owned library\n\
           store <operation> [APPID] --store steam|epic|all [--json] [--progress-json]\n\
           steam-update <APPID_OR_NAME> [--check-only] [--dir DIR] [--json]\n\
           steam-download <APPID_OR_NAME> [--dir DIR] [--qr | --user ACCOUNT] [--validate] [--branch BRANCH] [--dry-run]\n\
                                                Download or repair a Windows x64 Steam depot & run post-install setup\n\
           steam-postinstall <GAME_DIR> [--appid ID] [--out DIR]\n\
                                                Extract installscript.vdf registry & satisfy _CommonRedist\n\
           steam-convert <APPID_OR_NAME_OR_DIR> [--runtime-sdk DIR] [--allow-steam-ipc] [--bundle-msc] [--format app|aot-crate|shaders] [--no-static-aot] [--out PATH] [--max-fns N] [--shader-limit N] [--no-shaders] [--pso-manifest DIR] [--no-host-pso-prewarm] [--bundle-shader-cache [DIR]] [--precompiled-shaders [--shader-manifest DIR] [--native-pipelines host|family] [--with-moltenvk]] [--sign-identity ID]\n\
                                                One-click convert a Steam/Epic/store game or directory to macOS .app / AOT\n\
                                                For sealed apps only, --shader-kit DIR --out NEW.app [--manifest FILE] uses trusted kit tools without a checkout or Cargo. See steam-convert --help\n\
                                                --precompiled-shaders uses PORT_SHADER_COMPILER=native (default), msc or prefer-native. With native or prefer-native, --pso-manifest alone packages only recipes. Add --shader-manifest for standalone stages\n\
                                                For direct Vulkan app playback pass --vulkan-store DIR or --vulkan-capture DIR, plus --moltenvk FILE and --moltenvk-notices FILE. Both directories together check an imported store against the capture. PORT_SHADER_TARGET selects the exact deployment. Combine with --precompiled-shaders for Direct3D\n\
           steam-port <APPID_OR_NAME> [--runtime-sdk DIR] [--allow-steam-ipc] [--bundle-msc] [--qr | --user ACCOUNT] [--validate] [--skip-download] [--shader-limit N] [--no-shaders] [--no-static-aot] [--out PATH.app] [--copy-to /Volumes/SSD] [--dry-run]\n\
                                                Full end-to-end pipeline: Steam download -> .app bundle -> verify -> optional SSD copy\n\
           bundles [--dir DIR] [--json]                     List macOS and iOS .app/.ipa bundles and mounted external SSDs\n\
           bundle-verify <PATH.app...> [--full] [--json]\n\
                                                Verify an .app bundle is self-contained and portable (--full forces parallel re-hash; exit 4 on failure)\n\
           bundle-export <PATH.app|PATH.ipa> <DEST> [--force] [--json]\n\
                                                Verify and copy an .app bundle to an external SSD or target folder\n\
         \n\
         Top Games, Non-Gaming App, GPU Acceleration, Shader & .NET / CLR Commands:\n\
           game-profiles [--sync] [--json] [PE_FILES...]\n\
                                                List & audit top PC games & engine profiles (UE5, Source 2, RE, etc.)\n\
           app-audit <PE_FILE_OR_DIR...> [--json]\n\
                                                Audit desktop/CLI/IPC, GPU backends & embedded shaders\n\
           dotnet-audit <PE_FILE_OR_DIR...> [--strip-r2r OUT_FILE] [--json]\n\
                                                Audit .NET CLR / CoreCLR / ReadyToRun / Unity Mono / IL2CPP\n\
           shader-formats [--sync] [--json]     List shader inputs and supported operations\n\
           shader-inspect <FILE_OR_DIR...> [--json]\n\
           shader-inspect <PE> --offset N [--source-out FILE] [--json]\n\
                                                Inspect shader entries, Metal exports and verified .aw2s records\n\
           shader-convert <INPUT> [--compiler NAME] [--target OS-VERSION] [--stage STAGE] [--entry NAME] [--root-signature FILE]\n\
                                  [--msl-only] [--msl-out FILE] [--out FILE] [--aw2s-out FILE] [--reflection-out FILE] [--json]\n\
                                                Offline Direct3D, SPIR-V, WGSL, GLSL and Metal tools. See shader-convert --help\n\
           shader-merge [--shader-manifest DIR]... [--pso-manifest DIR]... --out NEW_DIR [--json]\n\
                                                Combine recorded inputs and verify their source blobs\n\
           precompile-shaders <FILE_OR_DIR...> [--cache DIR] [--limit N] [--jobs N] [--strict] [--native-target TARGET] [--json]\n\
                                                AOT extract & convert DX12/DX11/Vulkan shaders to Metal .metallib\n\
         \n\
         Extensibility & Scaffolding Commands (Add New Ops / DLLs / VFS / Anti-Cheat):\n\
           scaffold-op <MNEMONIC> [--category CAT] [--arm64 PATTERN] [--from-pe PE_FILE]\n\
                                                Generate ready-to-paste OpRecord & AOT lowering code\n\
           scaffold-dll <DLL_NAME> [PE_FILES...] [--write]\n\
                                                Generate a new Win32/middleware DLL builtin module\n\
           vfs-resolve <WIN_PATH...> [--drive-c DIR] [--app-dir DIR] [--mount WIN=HOST] [--json]\n\
                                                Test & inspect Windows VFS path/env/mount resolution\n\
           anticheat-audit <PE_FILE_OR_DIR...> [--json]\n\
                                                Audit direct syscalls, VEH traps, entropy & anti-debug checks (exit 5 if Ring-0 driver required)\n\
           doctor [--check|--fix] [--json] [PE_FILE_OR_DIR...]\n\
                                                Verify db/*.tsv drift (exit 4 on mismatch; --fix syncs), VFS & pipelines\n\
         \n\
         Diagnostic & Verification Toolkit (Any Windows Game / DLL):\n\
           runtime-audit <PE_FILE_OR_DIR...> [--only SUBSTR] [--json]\n\
                                                Static audit for MXCSR/FPCR, x87, AVX narrowing, approx-FP, lock-RMW, WaitOnAddress & RWX hazards\n\
           graphics-audit <TARGET...> [--deep] [--profile strict|compat|both] [--compile-msl] [--verify-blobs] [--no-compile] [--nax auto|0|1|both] [--ref DIR] [--report FILE] [--fail-on LEVEL] [--json]\n\
                                                Unified graphics hazard scan across game dirs, shaders, PSO manifests, CUDA/DLSS cubins, PNG frames & boot reports\n\
           shader-audit <FILE_OR_DIR...> [--deep] [--profile strict|compat|both] [--compile-msl] [--embedded] [--jobs N] [--fail-on LEVEL] [--json]\n\
                                                Scan DXIL/DXBC shaders & records.aw2m manifests for SFI0/wave/UAV/Inf-NaN hazards & native translation gaps\n\
           pso-audit <MANIFEST_OR_DIR...> [--verify-blobs] [--check-native] [--fail-on LEVEL] [--json]\n\
                                                Audit records.p2m PSO manifests for blob integrity, DXR hit-stage collisions, blend/format & mesh readiness\n\
           cubin-audit <FILE_OR_DIR...> [--no-compile] [--nax auto|0|1|both] [--fail-on LEVEL] [--json]\n\
                                                Sweep DLLs/cubins with CUDA fatbins through PTX-to-MSL & inventory graphics middleware DLL versions\n\
           frame-audit <PNG_OR_DIR...> [--ref PNG_OR_DIR] [--tile N] [--flicker-thresh F] [--diff-thresh F] [--fail-on LEVEL] [--json]\n\
                                                Detect flickering tiles, isolated black/NaN tiles, stuck frames & A/B diffs in 8-bit PNG captures\n\
           verify-x86 <PE_FILE_OR_DIR...> [--oracle] [--oracle-sample N] [--rebuild] [--json] [x86-verify flags...]\n\
                                                Offline 4-tier differential verifier (exit 4 on critical mismatch)\n\
           oracle <SNAP_OR_DIR...> [--max N] [--mxcsr HEX] [--quiet-matches] [--json]\n\
                                                Replay PORT_NAN_TRACE / x86-verify snapshots on real Rosetta 2 x86-64 hardware (exit 4 on mismatch)\n\
           bisect-runtime --cmd \"<REPRO>\" [--bisect-range MOD:LO..HI] [--json] [bisect flags...]\n\
                                                Run execution-mode knob matrix & O(log N) PORT_AOT_SKIP/PORT_JIT_SKIP binary search\n\
           live-probe --manifest TOML|--pe EXE [--game-dir DIR] [--script FILE] [--step CMD...] [--repeat N] [--json]\n\
                                                Frame-paced PORT_CONTROL_DIR automation, PNG capture & pass/fail repro harness\n\
           boot-triage --manifest TOML|--pe EXE [--game-dir DIR] [--args STR] [--timeout N] [--json] [--summary-only] [--log-file FILE]\n\
                                                Run port-runner headless, classify first blocker (imports/stubs/crash/panic/Metal/HRESULT/hang), and route to owning crate\n\
           nan-trace <PE_OR_TOML> [--game-dir DIR] [--module MOD] [--watch LO..HI] [--dump-dir DIR] [--log FILE] [--armed] [--run-oracle] [-- <game-args...>]\n\
                                                Launch port-runner pre-configured with PORT_NAN_TRACE + PORT_NAN_BOUNDARY (and optional Rosetta oracle)\n\
           bench [--mode aot|jit] [--only W1,W2] [--tolerance 0.25] [--baseline FILE] [--out FILE] [--runner PATH] [--update-baseline] [--no-compare] [--json]\n\
                                                Build & run Windows x64 guest benchmark workloads, emit JSON, and compare against chip-keyed baseline"
    );
    std::process::exit(exit_codes::USAGE_ERROR);
}

#[derive(Default)]
struct Roots {
    sdk: Option<PathBuf>,
    workspace: Option<PathBuf>,
}
static ROOTS: std::sync::OnceLock<Roots> = std::sync::OnceLock::new();

pub fn root_options(args: &mut Vec<String>) -> Result<()> {
    let mut roots = Roots::default();
    let mut i = 0;
    while i < args.len() {
        let opt = match args[i].as_str() {
            "--" => break,
            "--runtime-sdk" => &mut roots.sdk,
            "--shader-kit" if args.get(i + 1).is_some_and(|dir| {
                runtime_sdk::is_sdk(std::path::Path::new(dir))
            }) => &mut roots.sdk,
            "--workspace" => &mut roots.workspace,
            _ => {
                i += 1;
                continue;
            }
        };
        if opt.is_some() || i + 1 >= args.len() {
            return Err(usage_err(format!("expected one {} DIR", args[i])));
        }
        *opt = Some(args.remove(i + 1).into());
        args.remove(i);
    }
    ROOTS.set(roots).ok();
    Ok(())
}

fn selected_root() -> Result<PathBuf> {
    let roots = ROOTS.get().expect("CLI roots initialized");
    runtime_sdk::resolve(roots.sdk.clone(), roots.workspace.clone())
}

pub fn workspace_root() -> Result<PathBuf> {
    let root = selected_root()?;
    if runtime_sdk::is_sdk(&root) {
        runtime_sdk::verify(&root)?;
    }
    Ok(root)
}

pub fn runtime_command(cmd: &str, args: &[String]) -> Result<i32> {
    let json = args.iter().any(|s| s == "--json");
    let args: Vec<_> = args
        .iter()
        .filter(|s| *s != "--json")
        .map(String::as_str)
        .collect();
    let data = match (cmd, args.as_slice()) {
        ("setup-check", []) => port_factory::setup::check(selected_root()),
        ("sdk-info", []) => runtime_sdk::info(&selected_root()?)?,
        ("sdk-refresh-manifest", [dir]) => runtime_sdk::refresh(dir.as_ref())?,
        ("check-updates" | "sdk-install-update", options) => {
            let mut values = std::collections::BTreeMap::new();
            for pair in options.chunks(2) {
                let [key, value] = pair else { return Err(usage_err("missing option value")); };
                if values.insert(*key, *value).is_some() {
                    return Err(usage_err(format!("duplicate {key}")));
                }
            }
            if cmd == "check-updates" {
                let app = values.remove("--app-version").unwrap_or(env!("CARGO_PKG_VERSION"));
                let url = values.remove("--manifest-url");
                let file = values.remove("--manifest-file");
                if !values.is_empty() { return Err(usage_err("invalid check-updates option")); }
                let roots = ROOTS.get().expect("CLI roots initialized");
                let root = if roots.sdk.is_some() || roots.workspace.is_some()
                    || runtime_sdk::env_path("PORT_RUNTIME_SDK").is_some()
                {
                    Some(selected_root()?)
                } else {
                    selected_root().ok()
                };
                port_factory::updates::check(root.as_deref(), app, url, file)?
            } else {
                let archive = values.remove("--archive").ok_or_else(|| usage_err("missing --archive"))?;
                let hash = values.remove("--sha256").ok_or_else(|| usage_err("missing --sha256"))?;
                let dest = values.remove("--dest").map(std::path::Path::new);
                if !values.is_empty() { return Err(usage_err("invalid sdk-install-update option")); }
                port_factory::updates::install(archive.as_ref(), hash, dest)?
            }
        }
        ("sdk-verify", [dir]) => {
            let root = PathBuf::from(dir);
            if !runtime_sdk::is_sdk(&root) {
                anyhow::bail!("missing sdk-manifest.json in {dir}")
            }
            runtime_sdk::info(&root.canonicalize()?)?
        }
        ("install-msc", [pkg]) => port_factory::setup::install(pkg.as_ref(), None)?,
        ("install-msc", [pkg, "--dest", dir]) => {
            port_factory::setup::install(pkg.as_ref(), Some(dir.as_ref()))?
        }
        _ => return Err(usage_err(format!("invalid arguments for {cmd}"))),
    };
    bundle::print_report(cmd, json, data)
}

/// Lightweight cursor over CLI argument slices (`&[String]`) to simplify flag parsing.
pub struct ArgCursor<'a> {
    args: &'a [String],
    pos: usize,
}

impl<'a> ArgCursor<'a> {
    pub fn new(args: &'a [String]) -> Self {
        Self { args, pos: 0 }
    }

    pub fn next(&mut self) -> Option<&'a str> {
        let s = self.args.get(self.pos)?.as_str();
        self.pos += 1;
        Some(s)
    }

    pub fn next_or_err(&mut self, msg: &str) -> Result<&'a str> {
        self.next().ok_or_else(|| usage_err(msg))
    }

    pub fn next_path_or_err(&mut self, msg: &str) -> Result<PathBuf> {
        self.next_or_err(msg).map(PathBuf::from)
    }

    pub fn next_opt_value(&mut self) -> Option<&'a str> {
        let peek = self.args.get(self.pos)?.as_str();
        if peek.starts_with('-') {
            None
        } else {
            self.pos += 1;
            Some(peek)
        }
    }

    pub fn take_rest(&mut self) -> &'a [String] {
        let rest = &self.args[self.pos..];
        self.pos = self.args.len();
        rest
    }
}
