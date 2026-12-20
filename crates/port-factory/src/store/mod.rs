//! Checkout-independent storefront operations used by the CLI and Runtime SDK.
pub(crate) mod appinfo;
mod catalog;
mod epic;
mod process;
mod session;
mod steam;
pub(crate) mod tools;
mod types;
use crate::{
    bundle_common::TempDirGuard,
    json_output::{parse_json, JsonEnvelope},
    steam_library as lib,
};
use anyhow::{bail, ensure, Context, Result};
use process::*;
use serde_json::{json, Value};
use session::*;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};
use types::identifier;
pub use types::{Request, StoreBackend};

pub fn steam_user() -> Option<String> {
    ["PORT_STEAM_USER", "STEAM_USER"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
}
pub(crate) fn installed_game(store: &str, id: &str) -> Result<Option<Value>> {
    let request = Request { store: store.into(), op: "list-installed".into(), offline: true, ..Default::default() };
    let games = execute(&request)?;
    Ok(games["games"].as_array().and_then(|list| list.iter().find(|g| g["app_id"] == id)).cloned())
}

fn execute(r: &Request) -> Result<Value> {
    ensure!(home().is_absolute(), "HOME is required");
    if r.op == "install-tool" {
        return tools::install(r);
    }
    if r.store == "all" {
        let mut stores = Vec::new();
        for name in ["steam", "epic"] {
            let mut one = r.clone();
            one.store = name.into();
            stores.push(execute(&one).unwrap_or_else(
                |err| json!({"store":name,"is_complete":false,"warnings":[err.to_string()]}),
            ));
        }
        return Ok(json!({"stores":stores}));
    }
    let p = Profile::new(r)?;
    let backend: &dyn StoreBackend = match r.store.as_str() {
        "steam" => &steam::Steam(&p),
        "epic" => &epic::Epic(&p),
        _ => bail!("unknown store"),
    };
    match r.op.as_str() {
        "status" => Ok(backend.status()),
        "accounts" => backend.accounts(),
        "switch-account" => {
            ensure!(
                r.user.is_some()
                    && backend.accounts()?["accounts"]
                        .as_array()
                        .is_some_and(|a| a.iter().any(|v| v == &p.name)),
                "unknown profile"
            );
            p.activate()
        }
        "login" => backend.login(),
        "logout" => backend.logout(),
        "list-owned" => backend.owned(),
        "list-installed" => backend.installed(),
        "info" => backend.info(),
        "dlc" => {
            let v = backend.info()?;
            Ok(json!({"store":r.store,"app_id":r.id,"dlcs":v["dlcs"]}))
        }
        "download" | "verify" | "update" => backend.transfer(),
        "uninstall" => backend.uninstall(),
        "launch-args" => backend.launch(),
        _ => bail!("unknown store operation"),
    }
}
pub fn cli(args: &[String]) -> i32 {
    signals();
    let progress = args.iter().any(|s| s == "--progress-json");
    let result = Request::parse(args)
        .and_then(|r| execute(&r))
        .and_then(|value| {
            parse_json(&value.to_string()).map_err(|_| anyhow::anyhow!("invalid store response"))
        });
    let env = match result {
        Ok(data) => JsonEnvelope::ok("store", data),
        Err(e) => JsonEnvelope::error("store", 1, e.to_string()),
    };
    if progress {
        let mut row: Value = serde_json::from_str(&env.to_json_compact()).unwrap();
        row["event"] = json!(if env.ok { "complete" } else { "error" });
        event(row);
    } else {
        println!("{}", env.to_json_compact());
    }
    env.exit_code
}
pub(crate) fn legacy(opts: &lib::SteamDownloadOptions, prepare: bool) -> Result<PathBuf> {
    signals();
    let r = Request {
        op: "download".into(),
        store: "steam".into(),
        id: opts.app_id.to_string(),
        user: opts.username.clone(),
        branch: Some(opts.branch.clone()),
        out: Some(opts.output_dir.clone()),
        platform: "windows".into(),
        qr: opts.use_qr,
        validate: opts.validate,
        dry: opts.dry_run,
        ..Default::default()
    };
    let p = Profile::new(&r)?;
    if !opts.dry_run && lib::find_depot_downloader().is_none() {
        lib::install_depot_downloader(None)?;
    }
    let data = steam::Steam(&p).download(prepare)?;
    println!("{data}");
    Ok(opts.output_dir.clone())
}
fn manifest(dir: &Path, mut data: Value) -> Result<Value> {
    data["schema_version"] = json!(1);
    data["generated_by"] = json!("port-factory store");
    data["packaging_hook"] = json!({"format":"port-acquire-manifest-v1"});
    data["dlcs"] = json!(data["downloaded_dlcs"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|id| json!({"app_id":id,"installed":true}))
        .collect::<Vec<_>>());
    data["depots"] = json!(data["manifest_gids"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(id, gid)| json!({"depot_id":id,"manifest_gid":gid}))
        .collect::<Vec<_>>());
    data["install_dir"] = json!(dir);
    let (_, clean) = lib::sanitize_acquire_manifest_json(&data.to_string())?;
    let mut m: Value = serde_json::from_str(&clean)?;
    write(&dir.join(lib::ACQUIRE_MANIFEST_FILENAME), &m)?;
    m["install_path"] = json!(dir);
    Ok(m)
}
pub(crate) fn steam_dirs() -> Vec<PathBuf> {
    downloads("steam")
}
pub(crate) fn selected_steam_account() -> Option<String> {
    let r = Request {
        store: "steam".into(),
        ..Default::default()
    };
    let p = Profile::new(&r).ok()?;
    let s = read(&p.dir.join("session.json")).unwrap_or_default();
    s["steam_id64"]
        .as_str()
        .or_else(|| s["username"].as_str())
        .map(String::from)
        .or_else(steam_user)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lib::build_plan::{BuildInput, BuildPlan};
    #[test]
    fn manifest_round_trip_into_build_plan() {
        let t = temp().unwrap();
        let root = t.path();
        let pe = crate::win32_db::test_pe_fixture::build_synthetic_pe(
            false,
            &[0x31, 0xc0, 0xc3],
            &[],
            false,
        );
        fs::write(root.join("Start.exe"), pe).unwrap();
        manifest(root,json!({"store":"epic","app_id":"fixture","title":"Fixture","executable":"Start.exe","working_dir":".","launch_args":["-AUTH_PASSWORD=never-save","-keep"],"launch_env":{"TOKEN":"never-save","LANG":"de"}})).unwrap();
        assert!(
            !fs::read_to_string(root.join(lib::ACQUIRE_MANIFEST_FILENAME))
                .unwrap()
                .contains("never-save")
        );
        let plan = BuildPlan::resolve(root, BuildInput::default()).unwrap();
        let acquired = plan.acquisition.unwrap();
        assert_eq!(acquired.launch_args, ["-keep"]);
        assert_eq!(acquired.launch_env["LANG"], "de");
        assert_eq!(plan.exe_rel, "Start.exe");
    }
}
