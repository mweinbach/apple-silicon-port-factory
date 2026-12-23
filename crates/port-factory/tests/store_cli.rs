//! Store CLI contract tests run with an isolated HOME and synthetic helper processes.
use port_factory::bundle_common::TempDirGuard;
use serde_json::{json, Value};
use std::{
    fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Stdio},
};

fn steam_id(account: u32) -> u64 {
    76_561_197_960_265_728 + u64::from(account)
}

fn fixture() -> TempDirGuard {
    TempDirGuard::create_unique("store-cli").unwrap()
}
fn put(file: impl AsRef<Path>, data: impl AsRef<[u8]>) {
    let p = file.as_ref();
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, data).unwrap();
}
fn tool(home: &Path, name: &str, body: &str) {
    let bin = home.join(name);
    put(&bin, format!("#!/bin/sh\nset -eu\n{body}\n"));
    fs::set_permissions(bin, fs::Permissions::from_mode(0o755)).unwrap();
}
fn command(home: &Path, args: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_port-factory"));
    cmd.current_dir(home)
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .env("PORT_STORE_DIR", home.join("profiles"))
        .env("PORT_STEAM_HOME", home.join("client"))
        .env("PORT_LEGENDARY", home.join("legendary"))
        .env("PORT_DEPOT_DOWNLOADER", home.join("dd"))
        .env("PORT_RUNTIME_SDK", home.join("sdk"))
        .arg("store")
        .args(args.split_whitespace())
        .arg("--json");
    cmd
}
fn rows(mut cmd: Command, input: &str, success: bool) -> Vec<Value> {
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    if !input.is_empty() {
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
    }
    let out = child.wait_with_output().unwrap();
    let raw = String::from_utf8(out.stdout).unwrap();
    assert_eq!(out.status.success(), success, "{raw}");
    assert!(!raw.contains("DO_NOT_LOG"));
    raw.lines()
        .map(|line| {
            let v: Value = serde_json::from_str(line).unwrap();
            assert_eq!(v["schema_version"], 1);
            v
        })
        .collect()
}
fn call(home: &Path, args: &str) -> Value {
    rows(command(home, args), "", true).pop().unwrap()["data"].clone()
}

#[test]
fn steam_scopes_clients_and_caches_without_truncation() {
    let t = fixture();
    let h = t.path();
    let client = h.join("client");
    put(
        client.join("config/loginusers.vdf"),
        format!(
            r#""users" {{ "{}" {{ "AccountName" "first" "Timestamp" "999" }} "{}" {{ "AccountName" "second" "MostRecent" "1" "RememberPassword" "1" }} }}"#,
            steam_id(1), steam_id(2)
        ),
    );
    for (user, start, end) in [(1, 10, 11), (2, 1000, 1160)] {
        let apps = (start..end)
            .map(|id| format!(r#""{id}" {{ "name" "Sample {id}" }}"#))
            .collect::<String>();
        put(
            client.join(format!("userdata/{user}/config/localconfig.vdf")),
            format!(
                r#""UserLocalConfigStore" {{ "Software" {{ "Valve" {{ "Steam" {{ "apps" {{ {apps} }} }} }} }} }}"#
            ),
        );
    }
    put(client.join("userdata/1/config/librarycache/777.json"), "{}");
    let status = call(h, "status --store steam --offline");
    assert_eq!(status["state"], "local_client_remembered");
    assert_eq!(status["logged_in"], false);
    let v = call(h, "list-owned --store steam");
    assert_eq!(v["total"], 160);
    assert_eq!(v["source"], "local-cache");
    assert_eq!(v["is_complete"], false);
    assert!(!v["warnings"].as_array().unwrap().is_empty());
    let first = call(
        h,
        &format!("list-owned --store steam --steam-id {} --offline --offset 1 --limit 1", steam_id(1)),
    );
    assert_eq!(first["total"], 2);
    assert_eq!(first["games"][0]["app_id"], "777");
    for platform in ["macos", "ios"] {
        let rating = &first["games"][0]["compatibility"][platform];
        assert_eq!(rating["tier"], "untested");
        assert_eq!(rating["reasons"][0], "Not installed; static inspection pending");
    }
    let mut cmd = command(h, "status --store steam --offline");
    cmd.env("STEAM_USER", "first")
        .env("PORT_STEAM_USER", "second");
    assert_eq!(rows(cmd, "", true)[0]["data"]["username"], "second");
    let lib = h.join("external");
    put(
        client.join("config/libraryfolders.vdf"),
        format!(
            r#""libraryfolders" {{ "1" {{ "path" "{}" }} }}"#,
            lib.display()
        ),
    );
    put(
        lib.join("steamapps/appmanifest_33.acf"),
        r#""AppState" {"appid" "33" "name" "External" "installdir" "Folder"}"#,
    );
    fs::create_dir_all(lib.join("steamapps/common/Folder")).unwrap();
    put(h.join("Games/PortFactory/Steam/Old/steam_appid.txt"), "88");
    put(h.join("Games/PortFactory/steam/New/steam_appid.txt"), "89");
    let installed = call(h, "list-installed --store steam");
    assert_eq!(installed["total"], 3);
    for game in installed["games"].as_array().unwrap() {
        assert_eq!(game["compatibility"]["macos"]["tier"], "untested");
        assert!(game["compatibility"]["ios"]["import_coverage"].is_null());
    }
}

#[test]
fn epic_auth_progress_and_transient_launch() {
    let t = fixture();
    let h = t.path();
    tool(
        h,
        "legendary",
        r#"
cfg="$LEGENDARY_CONFIG_PATH"
case "$*" in *DO_NOT_LOG*) exit 44;; esac
case "$1" in
auth)
 if [ "$2" = "--delete" ]; then exit 0; fi
 read -r code
 test "$code" = DO_NOT_LOG
 echo '{}' > "$cfg/user.json";;
status) echo '{"account":"fixture","token":"DO_NOT_LOG"}';;
list-games) echo '[{"app_name":"game","app_title":"Fixture","asset_infos":{"Windows":{"build_version":"2"},"Mac":{}},"metadata":{"keyImages":[{"url":"img"}]},"dlcs":[{"app_name":"addon"}]}]';;
install)
 mkdir -p "$HOME/Games/PortFactory/epic/game"
 printf '{"game":{"title":"Example","install_path":"%s/Games/PortFactory/epic/game","version":"1","executable":"Start.exe"}}' "$HOME" > "$cfg/installed.json"
 echo 'Progress: 42.5% (4/10)' >&2;;
launch)
 echo '{"game_executable":"Start.exe","working_directory":".","egl_parameters":["-AUTH_PASSWORD=EXCHANGE","-AUTH_LOGIN=unused","-epicapp=game"],"environment":{"TOKEN":"DO_NOT_LOG"}}';;
*) exit 1;;
esac"#,
    );
    let rows = rows(
        command(
            h,
            "login --store epic --account work --code-stdin --progress-json",
        ),
        "{\"authorizationCode\":\"DO_NOT_LOG\"}\n",
        true,
    );
    assert_eq!(rows[0]["event"], "login_url");
    assert_eq!(rows.last().unwrap()["event"], "complete");
    self::rows(
        command(h, "login --store epic --account home --code-stdin"),
        "DO_NOT_LOG\n",
        true,
    );
    assert_eq!(call(h, "accounts --store epic")["active"], "home");
    assert_eq!(
        call(h, "switch-account work --store epic")["account"],
        "work"
    );
    let v = call(h, "list-owned --store epic");
    assert_eq!(v["games"][0]["version"], "2");
    assert_eq!(v["games"][0]["compatibility"]["ios"]["tier"], "untested");
    assert_eq!(v["games"][0]["dlcs"][0]["app_id"], "addon");
    let events = self::rows(
        command(h, "download game --store epic --progress-json"),
        "",
        true,
    );
    assert!(events.iter().any(|v| v["percent"] == 42.5));
    assert_eq!(
        call(h, "update game --store epic --check-only")["update_available"],
        true
    );
    assert!(!call(h, "launch-args game --store epic")
        .to_string()
        .contains("EXCHANGE"));
    assert!(call(h, "launch-args game --store epic --fresh-auth")
        .to_string()
        .contains("EXCHANGE"));
    let manifest =
        fs::read_to_string(h.join("Games/PortFactory/epic/game/port-acquire-manifest.json"))
            .unwrap();
    assert!(!manifest.contains("EXCHANGE"));
    assert!(!manifest.contains("DO_NOT_LOG"));
    let cfg = h.join("profiles/epic/profiles/work");
    assert_eq!(
        fs::metadata(cfg.join("session.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    put(
        h.join("Library/Application Support/heroic/legendaryConfig/legendary/installed.json"),
        json!({"other":{"install_path":h,"title":"Escape \"this\"","executable":"bin\\Other.exe"}})
            .to_string(),
    );
    let v = call(h, "list-installed --store epic");
    assert_eq!(v["total"], 2);
    assert!(v["games"]
        .as_array()
        .unwrap()
        .iter()
        .any(|g| g["executable"] == "bin/Other.exe"));
    call(h, "logout --store epic");
    assert!(!cfg.join("legendary/user.json").exists());
    assert!(!cfg.join("session.json").exists());
    assert!(h
        .join("profiles/epic/profiles/home/legendary/user.json")
        .exists());
}
#[test]
fn steam_qr_progress_gid_comparison_and_logout() {
    let t = fixture();
    let h = t.path();
    tool(
        h,
        "dd",
        r#"
case "$*" in
 *-qr*) echo 'Use the Steam Mobile App to sign in with this QR code:'; echo ' ██  ██ '; echo 'Success! Next time you can login with -username example -remember-password instead of -qr.';exit 1;;
 *-manifest-only*) echo 'Processing depot 55'; echo 'Manifest 18446744073709551614 (date)'; echo ' 36.25% file';;
 *) exit 44;;
esac"#,
    );
    let cfg=h.join("profiles/steam/profiles/default/depot-home/Library/Application Support/IsolatedStorage/a/b/c/AssemFiles/account.config");
    let compressed = {
        use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void};
        #[repr(C)]
        struct Z {
            ni: *const u8, ai: c_uint, ti: c_ulong,
            no: *mut u8, ao: c_uint, to: c_ulong,
            m: *const c_char, s: *mut c_void,
            za: usize, zf: usize, op: usize, dt: c_int, ad: c_ulong, rv: c_ulong,
        }
        #[link(name = "z")]
        extern "C" {
            fn zlibVersion() -> *const c_char;
            fn deflateInit2_(z: *mut Z, l: c_int, m: c_int, w: c_int, ml: c_int, st: c_int, v: *const c_char, sz: c_int) -> c_int;
            fn deflate(z: *mut Z, f: c_int) -> c_int;
            fn deflateEnd(z: *mut Z) -> c_int;
        }
        let payload = b"\x22\x0e\x0a\x07example\x12\x03abc";
        let mut out = vec![0u8; 256];
        unsafe {
            let mut z: Z = std::mem::zeroed();
            assert_eq!(deflateInit2_(&mut z, 1, 8, -15, 8, 0, zlibVersion(), std::mem::size_of::<Z>() as c_int), 0);
            z.ni = payload.as_ptr(); z.ai = payload.len() as c_uint;
            z.no = out.as_mut_ptr(); z.ao = out.len() as c_uint;
            assert_eq!(deflate(&mut z, 4), 1);
            out.truncate(z.to as usize);
            deflateEnd(&mut z);
        }
        out
    };
    put(&cfg, compressed);
    let v = rows(
        command(
            h,
            &format!("login --store steam --qr --steam-id {} --progress-json", steam_id(1)),
        ),
        "",
        true,
    );
    assert!(v.iter().any(|v| v["event"] == "qr_challenge"));
    assert!(v.iter().any(|v| v["percent"] == 36.25));
    let dir = h.join("Games/PortFactory/steam/45");
    for (gid, expected) in [("1", true), ("18446744073709551614", false)] {
        put(
            dir.join("port-acquire-manifest.json"),
            json!({"schema_version":1,"store":"steam","app_id":"45","manifest_gids":{"55":gid}})
                .to_string(),
        );
        assert_eq!(
            call(h, "update 45 --store steam --check-only")["update_available"],
            expected
        );
    }
    call(h, "logout --store steam");
    assert!(!cfg.exists());
    put(h.join("Games/PortFactory/Containers/45/save"), "save");
    call(h, "uninstall 45 --store steam");
    assert!(!dir.exists());
    assert!(h.join("Games/PortFactory/Containers/45/save").exists());
}
#[test]
fn secrets_and_bad_archive_fail_closed() {
    let t = fixture();
    let h = t.path();
    for flag in ["--password", "--code", "--token", "--branchpassword"] {
        let v = rows(
            command(
                h,
                &format!("login --store steam {flag} DO_NOT_LOG --progress-json"),
            ),
            "",
            false,
        );
        assert_eq!(v[0]["event"], "error");
    }
    let installed = h.join(".local/opt/legendary/legendary");
    put(&installed, "original");
    put(h.join("bad"), "tampered");
    rows(
        command(
            h,
            &format!(
                "install-tool legendary --archive bad --sha256 {}",
                "0".repeat(64)
            ),
        ),
        "",
        false,
    );
    assert_eq!(fs::read_to_string(installed).unwrap(), "original");
}
#[test]
fn epic_timeout_is_not_authenticated() {
    let t = fixture();
    tool(t.path(), "legendary", "sleep 30");
    let v = call(t.path(), "status --store epic");
    assert_eq!(v["logged_in"], false);
    assert_eq!(v["state"], "timed_out");
}

#[test]
fn cancellation_terminates_the_transfer_group() {
    use std::{thread, time::Duration};
    let t = fixture();
    let h = t.path();
    tool(
        h,
        "legendary",
        r#"
trap 'exit 1' TERM
sleep 30 &
echo "$!" > "$HOME/worker"
wait
"#,
    );
    let mut cli = command(h, "download example --store epic --progress-json")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    for _ in 0..200 {
        if h.join("worker").exists() {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    let pid: i32 = fs::read_to_string(h.join("worker"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    unsafe {
        libc::kill(cli.id() as i32, libc::SIGTERM);
    }
    for _ in 0..200 {
        if cli.try_wait().unwrap().is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(cli.try_wait().unwrap().is_some());
    let out = cli.wait_with_output().unwrap();
    assert!(!out.status.success());
    for _ in 0..200 {
        if unsafe { libc::kill(pid, 0) } != 0 {
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("transfer process still alive");
}
