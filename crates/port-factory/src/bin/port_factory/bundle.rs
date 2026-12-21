//! AOT prewarm / static Mach-O emission, iOS/macOS bundle packaging & verification,
//! external SSD export, and storage asset optimization CLI handlers.

use super::{emit_json, usage_err, workspace_root, ArgCursor};
use anyhow::{bail, Context, Result};
use port_factory::bundle_common::find_or_build_host_port_runner;
use port_factory::ios_bundle::{
    build_ios_bundle, format_ios_bundle_verify_report, device, signing, verify_with_options, IosBundleOptions,
    IosTarget,
};
use port_factory::json_output::{
    bundle_verify_data_json, bundles_list_data_json, exit_codes, ios_verify_data_json, JsonEnvelope,
};
use port_factory::pso_prewarm::{
    format_pso_prewarm_report, run_pso_prewarm, PsoPrewarmOptions,
};
use port_factory::steam_library::{
    export_app_bundle, format_bundle_verify_report, list_external_volumes,
    verify_app_bundle_with_options, VerifyBundleOptions,
};
use port_factory::storage_opt::{
    format_storage_opt_report, optimize_game_assets, parse_manifest_storage_config,
    StorageOptOptions, StorageOptProfile,
};
use port_factory::vfs::WinFs;
use std::path::PathBuf;

pub fn cmd_aot_prewarm(args: &[String]) -> Result<i32> {
    let mut pe_path: Option<PathBuf> = None;
    let mut manifest_path: Option<PathBuf> = None;
    let mut game_dir: Option<PathBuf> = None;
    let mut aot_dir: Option<PathBuf> = None;
    let mut max_funcs: Option<usize> = None;
    let mut aot_pcmap = false;
    let mut with_pso_prewarm = false;
    let mut pso_manifest_dirs: Vec<PathBuf> = Vec::new();
    let mut shader_manifest_dir: Option<PathBuf> = None;
    let mut shader_cache_dir: Option<PathBuf> = None;
    let mut pso_cache_dir: Option<PathBuf> = None;
    let mut verify_pso = false;
    let mut jobs: Option<usize> = None;
    let mut json = false;

    let mut cur = ArgCursor::new(args);
    while let Some(a) = cur.next() {
        match a {
            "--manifest" => manifest_path = Some(cur.next_path_or_err("--manifest requires FILE")?),
            "--game-dir" => game_dir = Some(cur.next_path_or_err("--game-dir requires DIR")?),
            "--aot-dir" => aot_dir = Some(cur.next_path_or_err("--aot-dir requires DIR")?),
            "--aot-pcmap" => aot_pcmap = true,
            "--max-funcs" | "--aot-max-funcs" => {
                let raw = cur.next_or_err("--max-funcs requires N")?;
                max_funcs = Some(
                    raw.parse()
                        .map_err(|_| usage_err(format!("invalid --max-funcs {raw:?}")))?,
                );
            }
            "--with-pso-prewarm" | "--prewarm-shaders" | "--pso-prewarm" => {
                with_pso_prewarm = true;
            }
            "--pso-manifest" => {
                with_pso_prewarm = true;
                pso_manifest_dirs.push(cur.next_path_or_err("--pso-manifest requires DIR")?);
            }
            "--shader-manifest" => {
                with_pso_prewarm = true;
                shader_manifest_dir = Some(cur.next_path_or_err("--shader-manifest requires DIR")?);
            }
            "--shader-cache" => {
                shader_cache_dir = Some(cur.next_path_or_err("--shader-cache requires DIR")?);
            }
            "--pso-cache" => {
                pso_cache_dir = Some(cur.next_path_or_err("--pso-cache requires DIR")?);
            }
            "--verify" => {
                with_pso_prewarm = true;
                verify_pso = true;
            }
            "--jobs" | "-j" => {
                let raw = cur.next_or_err("--jobs requires N")?;
                let n: usize = raw
                    .parse()
                    .map_err(|_| usage_err(format!("invalid --jobs {raw:?}")))?;
                if n == 0 {
                    return Err(usage_err("--jobs must be >= 1"));
                }
                jobs = Some(n);
            }
            "--json" => json = true,
            s if s.starts_with('-') => return Err(usage_err(format!("unknown flag {s:?}"))),
            p if pe_path.is_none() => pe_path = Some(PathBuf::from(p)),
            other => return Err(usage_err(format!("unexpected argument {other:?}"))),
        }
    }
    if pe_path.is_none() && manifest_path.is_none() {
        return Err(usage_err(
            "usage: port-factory aot-prewarm [PE_FILE] [--manifest FILE] [--game-dir DIR] [--aot-dir DIR] [--max-funcs N] [--with-pso-prewarm [--pso-manifest DIR] [--verify]] [--json]",
        ));
    }
    if let Some(ref pe) = pe_path.clone() {
        if pe.is_dir() {
            if game_dir.is_none() {
                game_dir = Some(pe.clone());
            }
            if manifest_path.is_some() {
                pe_path = None;
            } else {
                let discovered = port_factory::scanner::collect_pe_files(pe)?;
                let primary = port_factory::audit_game::select_primary_exe(pe, &discovered, None)
                    .or_else(|| discovered.first().cloned())
                    .ok_or_else(|| {
                        usage_err(format!(
                            "no valid x86-64 PE32+ binaries (.exe/.dll/.pyd/.node/.ocx) found in {}",
                            pe.display()
                        ))
                    })?;
                pe_path = Some(primary);
            }
        } else if !pe.is_file() {
            return Err(usage_err(format!(
                "PE file or directory not found: {}",
                pe.display()
            )));
        } else if !port_factory::scanner::is_valid_x64_pe_file(pe) {
            return Err(usage_err(format!(
                "not a valid x86-64 PE32+ binary: {}",
                pe.display()
            )));
        }
    }
    if let Some(ref mp) = manifest_path {
        if !mp.is_file() {
            return Err(usage_err(format!("manifest file not found: {}", mp.display())));
        }
    }

    let ws = workspace_root()?;
    let runner = find_or_build_host_port_runner(&ws)?;
    let mut cmd = std::process::Command::new(&runner);
    if let Some(ref mp) = manifest_path {
        cmd.arg("--manifest").arg(mp);
    }
    if let Some(ref gd) = game_dir {
        cmd.arg("--game-dir").arg(gd);
    }
    if let Some(ref pe) = pe_path {
        cmd.arg("--pe").arg(pe);
    }
    cmd.arg("--prewarm-aot");
    if json && !with_pso_prewarm {
        cmd.arg("--json");
    }
    if let Some(ref dir) = aot_dir {
        cmd.arg("--aot-dir").arg(dir);
    }
    if let Some(n) = max_funcs {
        cmd.arg("--aot-max-funcs").arg(n.to_string());
    }
    if aot_pcmap {
        cmd.arg("--aot-pcmap");
    }
    let out = cmd
        .output()
        .with_context(|| format!("invoking {} --prewarm-aot", runner.display()))?;
    if !out.stdout.is_empty() && !(json && with_pso_prewarm) {
        print!("{}", String::from_utf8_lossy(&out.stdout));
    }
    if !out.status.success() {
        if !out.stderr.is_empty() && !json {
            eprintln!("{}", String::from_utf8_lossy(&out.stderr));
        }
        return Ok(out.status.code().unwrap_or(exit_codes::RUNTIME_ERROR));
    }

    if with_pso_prewarm {
        let mut pso_opts = PsoPrewarmOptions::new(ws);
        pso_opts.manifest_path = manifest_path;
        pso_opts.game_dir = game_dir;
        pso_opts.pso_manifest_dirs = pso_manifest_dirs;
        pso_opts.shader_manifest_dir = shader_manifest_dir;
        pso_opts.shader_cache_dir = shader_cache_dir;
        pso_opts.pso_cache_dir = pso_cache_dir;
        pso_opts.jobs = jobs;
        pso_opts.verify = verify_pso;
        pso_opts.runner_override = Some(runner);
        let rep = run_pso_prewarm(&pso_opts)?;
        let (code, err_msg) = rep.exit_status(false);
        if json {
            return Ok(emit_json(&JsonEnvelope::with_status(
                "aot-prewarm",
                code,
                rep.to_json_data(),
                err_msg,
            )));
        }
        print!("{}", format_pso_prewarm_report(&rep));
        if let Some(ref msg) = err_msg {
            eprintln!("Error: {msg}");
        }
        return Ok(code);
    }
    Ok(exit_codes::OK)
}

pub fn cmd_pso_prewarm(args: &[String]) -> Result<i32> {
    let mut opts = PsoPrewarmOptions::new(workspace_root()?);
    let mut json = false;
    let mut sm13_libraries_only = false;

    let mut cur = ArgCursor::new(args);
    while let Some(a) = cur.next() {
        match a {
            "--manifest" | "-m" => {
                opts.manifest_path = Some(cur.next_path_or_err("--manifest requires FILE")?);
            }
            "--game-dir" => {
                opts.game_dir = Some(cur.next_path_or_err("--game-dir requires DIR_OR_APP")?);
            }
            "--pso-manifest" => {
                opts.pso_manifest_dirs
                    .push(cur.next_path_or_err("--pso-manifest requires DIR")?);
            }
            "--shader-manifest" => {
                opts.shader_manifest_dir =
                    Some(cur.next_path_or_err("--shader-manifest requires DIR")?);
            }
            "--shader-cache" => {
                opts.shader_cache_dir = Some(cur.next_path_or_err("--shader-cache requires DIR")?);
            }
            "--pso-cache" => {
                opts.pso_cache_dir = Some(cur.next_path_or_err("--pso-cache requires DIR")?);
            }
            "--jobs" | "-j" => {
                let raw = cur.next_or_err("--jobs requires N")?;
                let n: usize = raw
                    .parse()
                    .map_err(|_| usage_err(format!("invalid --jobs {raw:?}")))?;
                if n == 0 {
                    return Err(usage_err("--jobs must be >= 1"));
                }
                opts.jobs = Some(n);
            }
            "--sm13-libraries-only" => sm13_libraries_only = true,
            "--verify" => opts.verify = true,
            "--verify-only" => {
                opts.verify = true;
                opts.verify_only = true;
            }
            "--inspect" => opts.inspect_only = true,
            "--verify-blobs" => opts.verify_blob_hashes = true,
            "--export-bundle" | "--export" => {
                opts.export_bundle_dir =
                    Some(cur.next_path_or_err("--export-bundle requires DIR_OR_APP")?);
            }
            "--json" => json = true,
            s if s.starts_with('-') => {
                return Err(usage_err(format!("unknown pso-prewarm flag {s:?}")))
            }
            p if opts.game_dir.is_none() => {
                let pb = PathBuf::from(p);
                if pb.is_file()
                    && pb
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("toml"))
                {
                    opts.manifest_path = Some(pb);
                } else {
                    opts.game_dir = Some(pb);
                }
            }
            other => return Err(usage_err(format!("unexpected argument {other:?}"))),
        }
    }

    if let Some(ref mp) = opts.manifest_path {
        if !mp.is_file() {
            return Err(usage_err(format!("manifest file not found: {}", mp.display())));
        }
    }

    if sm13_libraries_only {
        let export = port_factory::pso_prewarm::sm13::run(&opts)?;
        if json {
            return Ok(emit_json(&JsonEnvelope::ok("pso-prewarm", export.to_json_data())));
        }
        println!(
            "Exported {} SM1–3 libraries, {} recipes and {} standalone requests to {} for {:?} {}.{}.\nPORT_SHADER_FINGERPRINT={}\nDevice preparation and package sealing remain separate steps.",
            export.libraries, export.recipes, export.standalone, export.root.display(),
            export.target.platform, export.target.min_os.0, export.target.min_os.1, export.namespace
        );
        return Ok(0);
    }

    let rep = run_pso_prewarm(&opts)?;
    let (code, err_msg) = rep.exit_status(opts.verify_blob_hashes);

    if json {
        return Ok(emit_json(&JsonEnvelope::with_status(
            "pso-prewarm",
            code,
            rep.to_json_data(),
            err_msg,
        )));
    }
    print!("{}", format_pso_prewarm_report(&rep));
    if let Some(ref msg) = err_msg {
        eprintln!("Error: {msg}");
    }
    Ok(code)
}

pub fn cmd_aot_static_obj(args: &[String]) -> Result<i32> {
    let mut input: Option<PathBuf> = None;
    let mut manifest_path: Option<PathBuf> = None;
    let mut out_path: Option<PathBuf> = None;
    let mut platform = "ios".to_string();
    let mut game_dir: Option<PathBuf> = None;
    let mut max_funcs: Option<usize> = None;

    let mut cur = ArgCursor::new(args);
    while let Some(a) = cur.next() {
        match a {
            "--manifest" => manifest_path = Some(cur.next_path_or_err("--manifest requires FILE")?),
            "--out" | "-o" => out_path = Some(cur.next_path_or_err("--out requires PATH")?),
            "--platform" | "--static-platform" => {
                platform = cur.next_or_err("--platform requires PLATFORM")?.to_string()
            }
            "--game-dir" => game_dir = Some(cur.next_path_or_err("--game-dir requires DIR")?),
            "--max-funcs" | "--aot-max-funcs" => {
                let raw = cur.next_or_err("--max-funcs requires N")?;
                max_funcs = Some(
                    raw.parse()
                        .map_err(|_| usage_err(format!("invalid --max-funcs {raw:?}")))?,
                );
            }
            s if s.starts_with('-') => return Err(usage_err(format!("unknown flag {s:?}"))),
            p if input.is_none() => input = Some(PathBuf::from(p)),
            other => return Err(usage_err(format!("unexpected argument {other:?}"))),
        }
    }
    if input.is_none() && manifest_path.is_none() {
        return Err(usage_err(
            "usage: port-factory aot-static-obj [PE_OR_AOT] --out <DIR_OR_O> [--platform ios|ios-sim|macos]",
        ));
    }
    if let Some(ref inp) = input {
        if !inp.is_file() {
            return Err(usage_err(format!("input file not found: {}", inp.display())));
        }
    }
    if let Some(ref mp) = manifest_path {
        if !mp.is_file() {
            return Err(usage_err(format!("manifest file not found: {}", mp.display())));
        }
    }
    let is_aot = input
        .as_ref()
        .and_then(|p| p.extension())
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("aot"));
    let out_target = out_path.unwrap_or_else(|| {
        if is_aot {
            input.as_ref().unwrap().with_extension("aot.o")
        } else {
            PathBuf::from("out/static-aot")
        }
    });

    let runner = find_or_build_host_port_runner(&workspace_root()?)?;
    let mut cmd = std::process::Command::new(&runner);
    if is_aot {
        cmd.arg("--aot-to-o")
            .arg(input.as_ref().unwrap())
            .arg("--out")
            .arg(&out_target)
            .arg("--static-platform")
            .arg(&platform);
    } else {
        if let Some(ref mp) = manifest_path {
            cmd.arg("--manifest").arg(mp);
        }
        if let Some(ref gd) = game_dir {
            cmd.arg("--game-dir").arg(gd);
        }
        if let Some(ref inp) = input {
            cmd.arg("--pe").arg(inp);
        }
        cmd.arg("--emit-static-o")
            .arg(&out_target)
            .arg("--static-platform")
            .arg(&platform);
        if let Some(n) = max_funcs {
            cmd.arg("--aot-max-funcs").arg(n.to_string());
        }
    }
    let out = cmd
        .output()
        .with_context(|| format!("invoking {} for aot-static-obj", runner.display()))?;
    if !out.stdout.is_empty() {
        print!("{}", String::from_utf8_lossy(&out.stdout));
    }
    if !out.status.success() {
        if !out.stderr.is_empty() {
            eprintln!("{}", String::from_utf8_lossy(&out.stderr));
        }
        bail!(
            "port-runner static Mach-O emission exited with status {}",
            out.status
        );
    }
    Ok(exit_codes::OK)
}

pub fn cmd_ios_device(command: &str, args: &[String]) -> Result<i32> {
    let mut json = false;
    let mut launch = false;
    let mut bundle_id = None;
    let mut id = None;
    let mut app = None;
    let mut cur = ArgCursor::new(args);
    while let Some(arg) = cur.next() {
        match arg {
            "--json" => json = true,
            _ if command != "ios-install" => return Err(usage_err(format!("unexpected argument {arg}"))),
            "--device" => id = Some(cur.next_or_err("--device requires ID")?),
            "--launch" => launch = true,
            "--bundle-id" => bundle_id = Some(cur.next_or_err("--bundle-id requires ID")?),
            p if !p.starts_with('-') && app.is_none() => app = Some(PathBuf::from(p)),
            _ => return Err(usage_err(format!("unexpected argument {arg}"))),
        }
    }
    let data = match command {
        "ios-devices" => {
            let devices = device::list()?;
            if !json {
                for d in &devices {
                    println!("{} ({}, {}, {} {}) {} / {} | {} {} tunnel={} {} Developer Mode={} free={:?}",
                        d.name,d.model,d.fidelity,d.platform,d.os_version,d.identifier,d.udid,d.state,
                        d.transport,d.tunnel,d.pairing,d.developer_mode,d.free_bytes);
                }
            }
            let mut data = serde_json::json!({"devices":devices});
            for (i, d) in devices.iter().enumerate() {
                data["devices"][i]["gpu_family"] = serde_json::json!(
                    device::gpu_family(&d.product_type).map(|v| format!("Apple{}", v - 1000))
                );
            }
            data
        }
        "ios-identities" => {
            let identities = signing::identities()?;
            if !json {
                for i in &identities {
                    println!("{}  {}  teams={}", i.sha1, i.name, i.team_ids.join(","));
                }
            }
            serde_json::json!({"identities":identities})
        }
        _ => {
            let app = app.context("ios-install requires PATH.app")?;
            let id = id.context("ios-install requires --device ID")?;
            let bundle = device::install(&app, id, launch, bundle_id)?;
            if !json {
                println!("Installed {bundle} on {id} (launch requested: {launch})");
            }
            serde_json::json!({"bundle_id":bundle,"device":id,"installed":true,"launched":launch})
        }
    };
    if json {
        let value = port_factory::json_output::parse_json(&data.to_string()).map_err(anyhow::Error::msg)?;
        return Ok(emit_json(&JsonEnvelope::ok(command, value)));
    }
    Ok(exit_codes::OK)
}

pub(super) fn gpu_family(value: &str) -> Result<dxil_metal::GpuFamily> {
    use dxil_metal::GpuFamily::*;
    match value {
        "apple7" => Ok(Apple7),
        "apple8" => Ok(Apple8),
        "apple9" => Ok(Apple9),
        _ => Err(usage_err("--gpu-family requires apple7|apple8|apple9")),
    }
}

pub fn cmd_ios_bundle(args: &[String]) -> Result<i32> {
    let mut source: Option<PathBuf> = None;
    let mut out_path: Option<PathBuf> = None;
    let mut staticlib = None;
    let mut target = IosTarget::Device;
    let mut title_override: Option<String> = None;
    let mut bundle_id: Option<String> = None;
    let mut exe_override: Option<String> = None;
    let mut manifest_override: Option<PathBuf> = None;
    let mut release = true;
    let mut deployment_target = "26.0".to_string();
    let mut team = None;
    let (mut plan, mut json) = (false, false);
    let mut named_profile = None;
    let mut legacy_profile = false;
    let mut keep_lang = None;
    let mut family = None;
    let mut moltenvk = None;
    let mut from_mac = None;
    let mut device_id = None;
    let mut install = false;
    let mut launch = false;
    let mut memory = false;
    let mut allow_adhoc = false;
    let mut emit_static_aot = true;
    let mut aot_max_funcs = 0usize;
    let mut extra_aot_objs: Vec<PathBuf> = Vec::new();
    let mut precompile_shaders = true;
    let mut shader_manifest = None;
    let mut pso_manifest = None;
    let mut bundle_shader_cache_from: Option<PathBuf> = None;
    let mut codesign_identity: Option<String> = None;
    let mut provisioning_profile: Option<PathBuf> = None;
    let mut emit_xcodegen_spec = false;
    let mut storage_opt = StorageOptOptions::from_profile(StorageOptProfile::None);

    let mut cur = ArgCursor::new(args);
    while let Some(a) = cur.next() {
        match a {
            "--out" | "-o" => out_path = Some(cur.next_path_or_err("--out requires PATH")?),
            "--ios-staticlib" => {
                staticlib = Some(cur.next_path_or_err("--ios-staticlib requires FILE")?)
            }
            "--plan" => plan = true,
            "--json" => json = true,
            "--profile" => {
                let name = cur.next_or_err("--profile requires full|balanced|compact")?;
                storage_opt =
                    StorageOptOptions::ios_profile(name).map_err(|e| usage_err(e.to_string()))?;
                named_profile = Some(name);
            }
            "--gpu-family" => {
                family = Some(gpu_family(
                    cur.next_or_err("--gpu-family requires FAMILY")?,
                )?)
            }
            "--moltenvk" => moltenvk = Some(cur.next_path_or_err("--moltenvk requires PATH")?),
            "--from-mac-capture" => {
                from_mac = Some(cur.next_path_or_err("--from-mac-capture requires PATH")?)
            }
            "--target" | "--platform" => {
                let raw = cur.next_or_err("--target requires device|sim")?;
                target = IosTarget::parse(raw)
                    .ok_or_else(|| usage_err(format!("invalid --target {raw:?} (expected device or sim)")))?;
            }
            "--title" => title_override = Some(cur.next_or_err("--title requires NAME")?.to_string()),
            "--bundle-id" => {
                bundle_id = Some(cur.next_or_err("--bundle-id requires ID")?.to_string())
            }
            "--exe" => exe_override = Some(cur.next_or_err("--exe requires NAME")?.to_string()),
            "--manifest" => {
                manifest_override = Some(cur.next_path_or_err("--manifest requires FILE")?)
            }
            "--release" => release = true,
            "--debug" => release = false,
            "--team" => team = Some(cur.next_or_err("--team requires ID")?.to_owned()),
            "--device" => device_id = Some(cur.next_or_err("--device requires ID")?.to_owned()),
            "--install" => install = true,
            "--launch" => { install = true; launch = true; }
            "--memory-entitlements" => memory = true,
            "--no-memory-entitlements" => memory = false,
            "--allow-adhoc" => allow_adhoc = true,
            "--deployment-target" => {
                deployment_target = cur
                    .next_or_err("--deployment-target requires VER")?
                    .to_string()
            }
            "--no-static-aot" => emit_static_aot = false,
            "--aot-max-funcs" | "--max-funcs" => {
                let raw = cur.next_or_err("--aot-max-funcs requires N")?;
                aot_max_funcs = raw
                    .parse()
                    .map_err(|_| usage_err(format!("invalid --aot-max-funcs {raw:?}")))?;
            }
            "--extra-aot-obj" => {
                extra_aot_objs.push(cur.next_path_or_err("--extra-aot-obj requires FILE.o")?)
            }
            "--no-precompile-shaders" => precompile_shaders = false,
            "--shader-manifest" => {
                shader_manifest = Some(cur.next_path_or_err("--shader-manifest requires DIR")?);
            }
            "--pso-manifest" => {
                pso_manifest = Some(cur.next_path_or_err("--pso-manifest requires DIR")?);
            }
            "--bundle-shader-cache" => {
                bundle_shader_cache_from = Some(
                    cur.next_opt_value()
                        .map(PathBuf::from)
                        .unwrap_or_else(WinFs::default_shader_cache_dir),
                );
            }
            "--optimize-storage" | "--storage-profile" => {
                legacy_profile = true;
                let raw = cur.next_or_err("--optimize-storage requires PROFILE")?;
                let prof = StorageOptProfile::parse(raw).ok_or_else(|| {
                    usage_err(format!(
                        "invalid --optimize-storage {raw:?} (expected none, lossless, high, or compact)"
                    ))
                })?;
                storage_opt = StorageOptOptions::from_profile(prof);
            }
            "--hevc-videos" => {
                storage_opt.hevc_videos = true;
                storage_opt.repack_archives = true;
            }
            "--no-hevc-videos" => storage_opt.hevc_videos = false,
            "--video-max-height" => {
                let raw = cur.next_or_err("--video-max-height requires N")?;
                storage_opt.video_max_height = raw
                    .parse()
                    .map_err(|_| usage_err(format!("invalid --video-max-height {raw:?}")))?;
            }
            "--video-bitrate" => {
                let raw = cur.next_or_err("--video-bitrate requires KBPS")?;
                storage_opt.video_bitrate_kbps = raw
                    .parse()
                    .map_err(|_| usage_err(format!("invalid --video-bitrate {raw:?}")))?;
            }
            "--max-tex-dim" => {
                let raw = cur.next_or_err("--max-tex-dim requires N")?;
                storage_opt.max_tex_dim = raw
                    .parse()
                    .map_err(|_| usage_err(format!("invalid --max-tex-dim {raw:?}")))?;
                if storage_opt.max_tex_dim > 0 {
                    storage_opt.repack_archives = true;
                }
            }
            "--strip-unused-dlls" => storage_opt.strip_unused_dlls = true,
            "--keep-lang" => {
                keep_lang = Some(cur.next_or_err("--keep-lang requires CODE")?.to_string());
                storage_opt.repack_archives = true;
            }
            "--strip-dlc" => {
                storage_opt.strip_dlc = true;
                storage_opt.repack_archives = true;
            }
            "--opt-jobs" => {
                let raw = cur.next_or_err("--opt-jobs requires N")?;
                storage_opt.jobs = raw
                    .parse()
                    .map_err(|_| usage_err(format!("invalid --opt-jobs {raw:?}")))?;
            }
            "--opt-dry-run" => storage_opt.dry_run = true,
            "--sign" | "--codesign" => {
                codesign_identity = Some(cur.next_or_err("--sign requires ID")?.to_string())
            }
            "--provisioning-profile" => {
                provisioning_profile =
                    Some(cur.next_path_or_err("--provisioning-profile requires FILE")?)
            }
            "--xcode-project" | "--xcodegen" => emit_xcodegen_spec = true,
            s if s.starts_with('-') => return Err(usage_err(format!("unknown flag {s:?}"))),
            p if source.is_none() => source = Some(PathBuf::from(p)),
            other => return Err(usage_err(format!("unexpected argument {other:?}"))),
        }
    }

    if json && !plan {
        return Err(usage_err("--json requires --plan for ios-bundle"));
    }
    if let Some(lang) = keep_lang {
        storage_opt.keep_lang = Some(lang);
    }
    if named_profile.is_some() {
        if legacy_profile {
            return Err(usage_err("choose --profile or --optimize-storage"));
        }
        storage_opt.repack_archives = false;
    }
    let Some(source) = source else {
        return Err(usage_err(
            "usage: port-factory ios-bundle <PE_OR_DIR_OR_TOML> --out <PATH.app|PATH.ipa>",
        ));
    };
    let out_path = out_path.unwrap_or_else(|| {
        let stem = source
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or("PortHost");
        PathBuf::from(format!("out/ios/{stem}.app"))
    });
    if install && (device_id.is_none() || target != IosTarget::Device ||
        out_path.extension().is_none_or(|e| e != "app") || allow_adhoc) {
        bail!("--install/--launch requires --device ID and a signed device .app");
    }

    let mut opts = IosBundleOptions::new(workspace_root()?, source, out_path);
    opts.staticlib = staticlib;
    let _capture_dir = if let Some(src) = from_mac {
        if shader_manifest.is_some() || pso_manifest.is_some() || bundle_shader_cache_from.is_some()
        {
            bail!("--from-mac-capture conflicts with explicit shader or PSO inputs");
        }
        dxil_metal::precompiled::ensure_outside_bundle(&src, &opts.out_path)?;
        if std::env::var_os("PORT_SHADER_COMPILER").is_none() {
            std::env::set_var("PORT_SHADER_COMPILER", "native");
        } else if dxil_metal::CompilerPolicy::from_env()? != dxil_metal::CompilerPolicy::Native {
            bail!("--from-mac-capture requires PORT_SHADER_COMPILER=native");
        }
        let dir = port_factory::bundle_common::TempDirGuard::create_unique("ios-capture")?;
        let sources = port_factory::ios_bundle::capture::Sources::discover(&src, &home()?)?;
        (shader_manifest, pso_manifest) = sources.merge(dir.path())?;
        Some(dir)
    } else {
        None
    };
    opts.gpu_family = family;
    opts.moltenvk = moltenvk.or(opts.moltenvk);
    opts.team = team;
    opts.device = device_id;
    opts.memory_entitlements = memory;
    opts.allow_adhoc = allow_adhoc;
    opts.target = target;
    opts.title_override = title_override;
    opts.bundle_id = bundle_id;
    opts.exe_override = exe_override;
    opts.manifest_override = manifest_override;
    opts.release = release;
    opts.deployment_target = deployment_target;
    opts.emit_static_aot = emit_static_aot;
    opts.aot_max_funcs = aot_max_funcs;
    opts.extra_aot_objs = extra_aot_objs;
    opts.precompile_shaders = precompile_shaders;
    opts.shader_manifest = shader_manifest;
    opts.pso_manifest = pso_manifest;
    opts.bundle_shader_cache_from = bundle_shader_cache_from;
    opts.codesign_identity = codesign_identity;
    opts.provisioning_profile = provisioning_profile;
    opts.emit_xcodegen_spec = emit_xcodegen_spec;
    if storage_opt.is_enabled() {
        opts.storage_opt = Some(storage_opt.clone());
    }

    if plan {
        let mut data = port_factory::ios_bundle::plan_storage(&opts)?;
        data["profile"] = serde_json::json!(named_profile.unwrap_or(if storage_opt.is_enabled() {
            storage_opt.profile.as_str()
        } else {
            "full"
        }));
        return print_report("ios-bundle", json, data);
    }
    let rep = build_ios_bundle(&opts)?;
    if install {
        device::install(&rep.output_path, opts.device.as_deref().unwrap(), launch, Some(&rep.bundle_id))?;
    }
    println!("=== iOS Bundle Built ===");
    println!("  Title              : {}", rep.title);
    println!("  Bundle ID          : {}", rep.bundle_id);
    println!(
        "  Target             : {} ({})",
        rep.target.as_str(),
        rep.target.rust_target()
    );
    println!("  Output             : {}", rep.output_path.display());
    println!("  Primary PE         : Game/{}", rep.primary_exe_rel);
    println!("  Static AOT Objects : {}", rep.static_aot_objects.len());
    println!("  Shaders Bundled    : {}", rep.shaders_bundled);
    if let Some(ref spec) = rep.xcodegen_spec_path {
        println!("  XcodeGen Spec      : {}", spec.display());
    }
    if let Some(ref srep) = rep.storage_opt_report {
        print!("{}", format_storage_opt_report(srep, &storage_opt));
    }
    print!("{}", format_ios_bundle_verify_report(&rep.verify));
    if !rep.verify.ok() {
        eprintln!(
            "Error: iOS bundle verification reported {} issue(s)",
            rep.verify.issues.len()
        );
        return Ok(exit_codes::VERIFICATION_FAILED);
    }
    Ok(exit_codes::OK)
}

pub fn cmd_ios_verify(args: &[String]) -> Result<i32> {
    let mut path: Option<PathBuf> = None;
    let mut json = false;
    let mut allow_adhoc = false;
    for a in args {
        match a.as_str() {
            "--json" => json = true,
            "--allow-adhoc" => allow_adhoc = true,
            s if s.starts_with('-') => return Err(usage_err(format!("unknown flag {s:?}"))),
            p if path.is_none() => path = Some(PathBuf::from(p)),
            other => return Err(usage_err(format!("unexpected argument {other:?}"))),
        }
    }
    let Some(path) = path else {
        return Err(usage_err(
            "usage: port-factory ios-verify <PATH.app|PATH.ipa> [--json]",
        ));
    };
    let rep = verify_with_options(&path, allow_adhoc)?;
    let code = if rep.ok() {
        exit_codes::OK
    } else {
        exit_codes::VERIFICATION_FAILED
    };
    if json {
        let data = ios_verify_data_json(&rep);
        let err_msg = (!rep.ok()).then(|| {
            format!("iOS bundle verification reported {} issue(s)", rep.issues.len())
        });
        return Ok(emit_json(&JsonEnvelope::with_status(
            "ios-verify",
            code,
            data,
            err_msg,
        )));
    }
    print!("{}", format_ios_bundle_verify_report(&rep));
    Ok(code)
}

pub fn cmd_optimize_assets(args: &[String]) -> Result<i32> {
    let mut src_dir: Option<PathBuf> = None;
    let mut out_dir: Option<PathBuf> = None;
    let mut manifest_path: Option<PathBuf> = None;
    let mut opts = StorageOptOptions::from_profile(StorageOptProfile::High);
    let mut profile_explicit = false;

    let mut cur = ArgCursor::new(args);
    while let Some(a) = cur.next() {
        match a {
            "--out" | "-o" | "--dst" => out_dir = Some(cur.next_path_or_err("--out requires DIR")?),
            "--manifest" | "-m" => {
                manifest_path = Some(cur.next_path_or_err("--manifest requires FILE")?)
            }
            "--profile" => {
                let raw = cur.next_or_err("--profile requires PROFILE")?;
                let prof = StorageOptProfile::parse(raw).ok_or_else(|| {
                    usage_err(format!(
                        "invalid --profile {raw:?} (expected lossless, high, or compact)"
                    ))
                })?;
                opts = StorageOptOptions::from_profile(prof);
                profile_explicit = true;
            }
            "--hevc-videos" => {
                if !profile_explicit {
                    opts = StorageOptOptions::from_profile(StorageOptProfile::None);
                    profile_explicit = true;
                }
                opts.hevc_videos = true;
                opts.repack_archives = true;
            }
            "--no-hevc-videos" => opts.hevc_videos = false,
            "--video-max-height" => {
                let raw = cur.next_or_err("--video-max-height requires N")?;
                opts.video_max_height = raw
                    .parse()
                    .map_err(|_| usage_err(format!("invalid --video-max-height {raw:?}")))?;
            }
            "--video-bitrate" => {
                let raw = cur.next_or_err("--video-bitrate requires KBPS")?;
                opts.video_bitrate_kbps = raw
                    .parse()
                    .map_err(|_| usage_err(format!("invalid --video-bitrate {raw:?}")))?;
            }
            "--max-tex-dim" => {
                let raw = cur.next_or_err("--max-tex-dim requires N")?;
                opts.max_tex_dim = raw
                    .parse()
                    .map_err(|_| usage_err(format!("invalid --max-tex-dim {raw:?}")))?;
                if opts.max_tex_dim > 0 {
                    opts.repack_archives = true;
                }
            }
            "--strip-unused-dlls" => opts.strip_unused_dlls = true,
            "--no-strip-unused-dlls" => opts.strip_unused_dlls = false,
            "--keep-lang" => {
                opts.keep_lang = Some(cur.next_or_err("--keep-lang requires CODE")?.to_string());
                opts.repack_archives = true;
            }
            "--strip-dlc" => {
                opts.strip_dlc = true;
                opts.repack_archives = true;
            }
            "--jobs" | "-j" => {
                let raw = cur.next_or_err("--jobs requires N")?;
                opts.jobs = raw
                    .parse()
                    .map_err(|_| usage_err(format!("invalid --jobs {raw:?}")))?;
            }
            "--dry-run" => opts.dry_run = true,
            s if s.starts_with('-') => return Err(usage_err(format!("unknown flag {s:?}"))),
            p if src_dir.is_none() => src_dir = Some(PathBuf::from(p)),
            other => return Err(usage_err(format!("unexpected argument {other:?}"))),
        }
    }

    let Some(src_dir) = src_dir else {
        return Err(usage_err(
            "usage: port-factory optimize-assets <SRC_DIR> --out <DST_DIR>",
        ));
    };
    let Some(out_dir) = out_dir else {
        return Err(usage_err("optimize-assets requires --out <DST_DIR>"));
    };

    opts.workspace_root = Some(workspace_root()?);
    if manifest_path.is_none() {
        let sibling = src_dir.join("game.toml");
        if sibling.is_file() {
            manifest_path = Some(sibling);
        }
    }
    if let Some(ref mp) = manifest_path {
        let text = std::fs::read_to_string(mp)
            .with_context(|| format!("reading manifest {}", mp.display()))?;
        let cfg = parse_manifest_storage_config(&text);
        opts.apply_manifest_config(&cfg);
    }

    let rep = optimize_game_assets(&src_dir, &out_dir, &opts, None)?;
    print!("{}", format_storage_opt_report(&rep, &opts));
    Ok(exit_codes::OK)
}

pub fn cmd_bundles(args: &[String]) -> Result<i32> {
    let mut json = false;
    let mut dirs = Vec::new();
    let mut cur = ArgCursor::new(args);
    while let Some(a) = cur.next() {
        match a {
            "--dir" => dirs.push(cur.next_path_or_err("--dir requires DIR")?),
            "--json" => json = true,
            other => return Err(usage_err(format!("unknown bundles flag {other:?}"))),
        }
    }
    let root = workspace_root()?;
    let bundles = port_factory::steam_library::list_packaged_bundles_in(&root, dirs);
    let vols = list_external_volumes();
    if json {
        let data = bundles_list_data_json(&bundles, &vols);
        return Ok(emit_json(&JsonEnvelope::ok("bundles", data)));
    }
    println!("=== Packaged macOS and iOS Bundles ({}) ===", bundles.len());
    for b in &bundles {
        let gb = (b.size_bytes as f64) / (1024.0 * 1024.0 * 1024.0);
        let mut fws = Vec::new();
        if b.has_metal_irconverter {
            fws.push("MSC");
        }
        if b.has_dxilconv {
            fws.push("DXILConv");
        }
        if b.has_moltenvk {
            fws.push("MoltenVK");
        }
        println!(
            "  - {:24} {:>6.2} GiB | runtime={:20} | aot={} | fw=[{}] | {}",
            format!("{} {} {} {}", b.name, b.platform, b.bundle_id, b.signing),
            gb,
            b.runtime,
            b.aot_modules,
            fws.join(","),
            b.path.display()
        );
    }
    println!("\n=== Mounted External Volumes ({}) ===", vols.len());
    if vols.is_empty() {
        println!("  (none mounted under /Volumes/)");
    } else {
        for v in &vols {
            let free_gb = (v.free_bytes as f64) / (1024.0 * 1024.0 * 1024.0);
            let total_gb = (v.total_bytes as f64) / (1024.0 * 1024.0 * 1024.0);
            println!(
                "  - {:24} {:>6.1} GiB free / {:>6.1} GiB total | {}",
                v.name,
                free_gb,
                total_gb,
                v.path.display()
            );
        }
    }
    Ok(exit_codes::OK)
}

pub fn cmd_bundle_verify(args: &[String]) -> Result<i32> {
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut json = false;
    let mut full_rehash = false;
    for a in args {
        match a.as_str() {
            "--json" => json = true,
            "--full" | "--full-hash" | "--rehash" => full_rehash = true,
            s if s.starts_with('-') => return Err(usage_err(format!("unknown flag {s:?}"))),
            p => paths.push(PathBuf::from(p)),
        }
    }
    if paths.is_empty() {
        return Err(usage_err("bundle-verify requires <PATH.app> [--full] [--json]"));
    }
    let opts = VerifyBundleOptions { full_rehash };
    let mut reports = Vec::new();
    let mut all_ok = true;
    for p in &paths {
        let report = verify_app_bundle_with_options(p, &opts)?;
        if !json {
            print!("{}", format_bundle_verify_report(&report));
        }
        if !report.passed() {
            all_ok = false;
        }
        reports.push(report);
    }
    let code = if all_ok {
        exit_codes::OK
    } else {
        exit_codes::VERIFICATION_FAILED
    };
    if json {
        let data = bundle_verify_data_json(&reports);
        let failed = reports.iter().filter(|r| !r.passed()).count();
        let err_msg = (!all_ok).then(|| format!("{failed} bundle(s) failed verification"));
        return Ok(emit_json(&JsonEnvelope::with_status(
            "bundle-verify",
            code,
            data,
            err_msg,
        )));
    }
    Ok(code)
}

pub fn cmd_bundle_export(args: &[String]) -> Result<i32> {
    let mut positional: Vec<PathBuf> = Vec::new();
    let mut force = false;
    for a in args {
        match a.as_str() {
            "--force" => force = true,
            other if other.starts_with('-') => {
                return Err(usage_err(format!("unknown bundle-export flag {other:?}")))
            }
            other => positional.push(PathBuf::from(other)),
        }
    }
    if positional.len() != 2 {
        return Err(usage_err(
            "bundle-export requires <PATH.app> <DEST_DIR_OR_SSD> [--force]",
        ));
    }
    export_app_bundle(&positional[0], &positional[1], force)?;
    Ok(exit_codes::OK)
}

fn home() -> Result<PathBuf> {
    Ok(PathBuf::from(
        std::env::var_os("HOME").context("missing HOME")?,
    ))
}

pub fn capture(command: &str, args: &[String]) -> Result<i32> {
    use port_factory::ios_bundle::capture::{self, Sources};
    let record = command == "capture-shaders";
    let (mut source, mut output, mut json) = (None, None, false);
    let mut inputs = Sources::default();
    let mut cur = ArgCursor::new(args);
    while let Some(a) = cur.next() {
        match a {
            "--json" => json = true,
            "--out" if record => output = Some(cur.next_path_or_err("--out requires DIR")?),
            "--shader-manifest" if !record => inputs
                .shaders
                .push(cur.next_path_or_err("--shader-manifest requires DIR")?),
            "--pso-manifest" if !record => inputs
                .pipelines
                .push(cur.next_path_or_err("--pso-manifest requires DIR")?),
            p if !p.starts_with('-') && source.is_none() => source = Some(PathBuf::from(p)),
            _ => return Err(usage_err(format!("unexpected argument {a}"))),
        }
    }
    if record {
        use std::process::{Command, Stdio};
        let src = source
            .context("capture-shaders requires a macOS .app or game.toml")?
            .canonicalize()?;
        let app = src.extension().is_some_and(|s| s == "app");
        let mut cmd = if app {
            Command::new(capture::executable(&src)?)
        } else {
            let mut c = Command::new(find_or_build_host_port_runner(&workspace_root()?)?);
            c.arg("--manifest").arg(&src);
            c
        };
        let dst = std::path::absolute(match output {
            Some(dir) => dir,
            None if app => capture::container(&src, &home()?)?,
            None => PathBuf::from("ShaderCache"),
        })?;
        if app {
            dxil_metal::precompiled::ensure_outside_bundle(&src, &dst)?;
        }
        dxil_metal::precompiled::ensure_unsealed_destination(&dst)?;
        std::fs::create_dir_all(&dst)?;
        let status = cmd
            .env("PORT_SHADER_CACHE", &dst)
            .env("PORT_PSO_CACHE", dst.join("pso"))
            .env("PORT_SHADER_MANIFEST", dst.join("manifest"))
            .env("PORT_PSO_MANIFEST", dst.join("pso/pso_manifest"))
            .env("PORT_SHADER_CACHE_FALLBACK", "0")
            .env("PORT_SHADER_MANIFEST_FALLBACK", "0")
            .env("PORT_PSO_MANIFEST_FALLBACK", "0")
            .stdout(if json {
                Stdio::null()
            } else {
                Stdio::inherit()
            })
            .status()?;
        if !status.success() {
            bail!(
                "capture exited {status}. Inspect partial output with shader-capture-inspect {}",
                dst.display()
            );
        }
        source = Some(dst);
    }
    if let Some(src) = source {
        if !inputs.shaders.is_empty() || !inputs.pipelines.is_empty() {
            bail!("choose a capture path or explicit manifests");
        }
        inputs = Sources::discover(&src, &home()?)?;
    } else if inputs.shaders.is_empty() && inputs.pipelines.is_empty() {
        return Err(usage_err(
            "shader-capture-inspect requires PATH or explicit manifests",
        ));
    }
    let mut data = serde_json::to_value(inputs.inspect()?)?;
    data["sources"] = serde_json::to_value(inputs)?;
    print_report(command, json, data)
}

pub(super) fn print_report(command: &str, json: bool, data: serde_json::Value) -> Result<i32> {
    if json {
        let value =
            port_factory::json_output::parse_json(&data.to_string()).map_err(anyhow::Error::msg)?;
        return Ok(emit_json(&JsonEnvelope::ok(command, value)));
    }
    println!("{}", serde_json::to_string_pretty(&data)?);
    Ok(exit_codes::OK)
}

pub fn estimate(args: &[String]) -> Result<i32> {
    let (mut src, mut out, mut device_id, mut json, mut profile) =
        (None, PathBuf::from("out/app.app"), None, false, "full");
    let mut cur = ArgCursor::new(args);
    while let Some(a) = cur.next() {
        match a {
            "--device" => device_id = Some(cur.next_or_err("--device requires ID")?),
            "--out" => out = cur.next_path_or_err("--out requires PATH")?,
            "--json" => json = true,
            "--profile" => profile = cur.next_or_err("--profile requires full|balanced|compact")?,
            p if !p.starts_with('-') && src.is_none() => src = Some(PathBuf::from(p)),
            _ => return Err(usage_err(format!("unexpected argument {a}"))),
        }
    }
    let dir = src.context("estimate-storage requires a game directory")?;
    let mut opts = StorageOptOptions::ios_profile(profile)?;
    if dir.join("game.toml").is_file() {
        opts.apply_manifest_config(&parse_manifest_storage_config(&std::fs::read_to_string(
            dir.join("game.toml"),
        )?));
    }
    let free = device_id
        .map(device::lookup)
        .transpose()?
        .and_then(|d| d.free_bytes);
    let mut data = port_factory::storage_opt::estimate_storage(&dir, &out, &opts, free)?;
    data["profile"] = serde_json::json!(profile);
    print_report("estimate-storage", json, data)
}
