use super::*;
use std::collections::BTreeSet;

pub struct Epic<'a>(pub &'a Profile<'a>);
const LOGIN:&str="https://www.epicgames.com/id/login?redirectUrl=https%3A//www.epicgames.com/id/api/redirect%3FclientId%3D34a02cf8f4414e29b15921876da36f9a%26responseType%3Dcode";

fn default_config() -> PathBuf {
    std::env::var_os("PORT_LEGENDARY_CONFIG")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".config/legendary"))
}
fn game(v: &Value, platform: &str) -> Result<Value> {
    let id = v["app_name"]
        .as_str()
        .context("missing Legendary app_name")?;
    let assets = &v["asset_infos"];
    let platforms: Vec<_> = assets
        .as_object()
        .into_iter()
        .flat_map(|m| m.keys())
        .map(|s| s.to_lowercase())
        .collect();
    let dlcs = v["dlcs"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|d| game(d, platform))
        .collect::<Result<Vec<_>>>()?;
    Ok(
        json!({"store":"epic","app_id":id,"title":v["app_title"].as_str().unwrap_or(id),"platforms":platforms,
 "version":assets[platform].get("build_version").unwrap_or(&v["app_version"]),"key_images":v["metadata"]["keyImages"],
 "download_size_bytes":v["download_size"],"disk_size_bytes":v["install_size"],"dlcs":dlcs}),
    )
}
impl Epic<'_> {
    fn config(&self) -> PathBuf {
        if self.0.name == "default" {
            default_config()
        } else {
            self.0.dir.join("legendary")
        }
    }
    fn cmd(&self, args: &[&str]) -> Result<Command> {
        let mut cmd = Command::new(tools::legendary().context("install legendary first")?);
        cmd.env("LEGENDARY_CONFIG_PATH", self.config())
            .env("BROWSER", "/usr/bin/true")
            .args(args);
        Ok(cmd)
    }
    fn query(&self, args: &[&str], timeout: u64) -> Result<Value> {
        output(&mut self.cmd(args)?, self.0.r, Input::None, timeout)
    }
    fn action(&self, args: &[&str]) -> Result<()> {
        let r = self.0.r;
        progress(r, args[0], None, None, None);
        let (ok, s) = run(self.cmd(args)?.arg("--yes"), r, Input::None, 0, true)?;
        ensure!(
            ok && !s.contains("Verification failed")
                && !s.contains("[cli] ERROR")
                && !s.contains("[cli] CRITICAL"),
            "legendary {} failed",
            args[0]
        );
        Ok(())
    }
    fn platform(&self) -> Result<&'static str> {
        match self.0.r.platform.as_str() {
            "windows" => Ok("Windows"),
            "mac" | "macos" => Ok("Mac"),
            _ => bail!("Legendary requires Windows or Mac"),
        }
    }
    fn check_installation(&self) -> Result<()> {
        let r = self.0.r;
        if r.op != "download" {
            if let Some(expected) = &r.out {
                ensure!(self.current()["install_path"] == json!(expected),
                    "selected installation does not match the active Legendary profile");
            }
        }
        Ok(())
    }
    fn current(&self) -> Value {
        read(&self.config().join("installed.json")).unwrap_or_default()[&self.0.r.id].clone()
    }
    fn games(&self) -> Result<Vec<Value>> {
        let platform = self.platform()?;
        let v = self.query(
            &[
                "list-games",
                "--json",
                "--platform",
                platform,
                "--include-non-installable",
            ],
            180,
        )?;
        let installed = read(&self.config().join("installed.json")).unwrap_or_default();
        v.as_array()
            .context("expected Legendary game array")?
            .iter()
            .map(|v| {
                let mut g = game(v, platform)?;
                let i = &installed[g["app_id"].as_str().unwrap()];
                g["install_path"] = i["install_path"].clone();
                g["executable"] = json!(i["executable"].as_str().map(|s|s.replace('\\',"/")));
                g["installed_version"] = i["version"].clone();
                g["installed"] = json!(i["install_path"]
                    .as_str()
                    .is_some_and(|s| Path::new(s).is_dir()));
                Ok(g)
            })
            .collect()
    }
}
impl StoreBackend for Epic<'_> {
    fn status(&self) -> Value {
        let r = self.0.r;
        let mut args = vec!["status", "--json"];
        if r.offline {
            args.push("--offline");
        }
        let result = self.query(&args, 10);
        let user = result
            .as_ref()
            .ok()
            .and_then(|v| v["account"].as_str())
            .filter(|s| !s.is_empty() && !s.starts_with('<'));
        let state = if result.as_ref().is_err_and(|e| e.to_string() == "timed_out") {
            "timed_out"
        } else if r.offline {
            "offline"
        } else if user.is_some() {
            "authenticated"
        } else {
            "logged_out"
        };
        json!({"store":"epic","account":self.0.name,"display_name":user,"logged_in":state=="authenticated","state":state,"offline":r.offline,"tool_installed":tools::legendary().is_some(),"warning":result.as_ref().err().map(|e|e.to_string())})
    }
    fn accounts(&self) -> Result<Value> {
        let mut names = self.0.known();
        if default_config().join("user.json").is_file() && !names.iter().any(|s| s == "default") {
            names.push("default".into())
        }
        Ok(json!({"store":"epic","active":self.0.name,"accounts":names}))
    }
    fn login(&self) -> Result<Value> {
        let r = self.0.r;
        ensure!(r.code, "use --code-stdin with an Epic authorizationCode");
        let mut cmd = self.cmd(&["auth", "--disable-webview"])?;
        private(&self.config())?;
        ensure!(
            !self.config().join("user.json").is_file(),
            "profile already has credentials. Log out or select a different profile"
        );
        if r.progress {
            event(json!({"event":"login_url","url":LOGIN}))
        } else {
            eprintln!("{LOGIN}")
        }
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        let code = if line.trim().starts_with('{') {
            serde_json::from_str::<Value>(&line)
                .ok()
                .and_then(|v| v["authorizationCode"].as_str().map(String::from))
                .context("expected authorizationCode")?
        } else {
            line.trim().trim_matches('"').into()
        };
        ensure!(
            !code.is_empty() && !code.contains(char::is_control),
            "invalid Epic code"
        );
        ensure!(
            run(
                &mut cmd,
                r,
                Input::Bytes(format!("{code}\n").as_bytes()),
                90,
                true
            )?
            .0,
            "Epic authentication failed"
        );
        let status = self.status();
        ensure!(
            status["logged_in"] == true,
            "Epic login could not be verified"
        );
        self.0
            .save(json!({"display_name":status["display_name"]}))?;
        Ok(status)
    }
    fn logout(&self) -> Result<Value> {
        if let Ok(mut cmd) = self.cmd(&["auth", "--delete"]) {
            let _ = run(&mut cmd, self.0.r, Input::None, 10, true);
        }
        remove(&self.config().join("user.json"))?;
        self.0.clear()
    }
    fn owned(&self) -> Result<Value> {
        let r = self.0.r;
        if r.offline {
            let mut local = self.installed()?;
            local["is_complete"] = json!(false);
            local["warnings"] = json!(["offline, installed games only"]);
            return Ok(local);
        }
        Ok(r.listing("legendary", true, vec![], self.games()?))
    }
    fn installed(&self) -> Result<Value> {
        let mut configs = vec![
            self.config(),
            default_config(),
            home().join(".config/legendary"),
            home().join("Library/Application Support/heroic/legendaryConfig/legendary"),
        ];
        configs.extend(
            directories(&root().join("epic/profiles"))
                .iter()
                .map(|d| d.join("legendary")),
        );
        let mut games = Vec::new();
        let mut seen = BTreeSet::new();
        let mut warnings = vec![];
        for config in configs {
            let file = config.join("installed.json");
            if !file.exists() {
                continue;
            }
            let Ok(Value::Object(rows)) = read(&file) else {
                warnings.push(format!("invalid {}", file.display()));
                continue;
            };
            for (key, g) in rows {
                let Some(dir) = g["install_path"].as_str() else {
                    continue;
                };
                let id = g["app_name"].as_str().unwrap_or(&key);
                if !Path::new(dir).is_dir() || !seen.insert((id.to_string(), PathBuf::from(dir))) {
                    continue;
                }
                games.push(json!({"store":"epic","app_id":id,"title":g["title"],"install_path":dir,"executable":g["executable"].as_str().map(|s|s.replace('\\',"/")),"version":g["version"],"platform":g["platform"],"disk_size_bytes":g["install_size"],"installed":true}));
            }
        }
        for (dir, m) in managed("epic") {
            if seen.insert((m["app_id"].as_str().unwrap_or_default().into(), dir.clone())) {
                games.push(json!({"store":"epic","app_id":m["app_id"],"title":m["title"],"install_path":dir,"executable":m["executable"],"version":m["version"],"platform":m["platform"],"installed":true}));
            }
        }
        Ok(self
            .0
            .r
            .listing("local-cache", warnings.is_empty(), warnings, games))
    }
    fn info(&self) -> Result<Value> {
        let r = self.0.r;
        let mut args = vec!["info", &r.id, "--platform", self.platform()?, "--json"];
        if r.offline {
            args.push("--offline")
        }
        let v = self.query(&args, 90)?;
        let mut g = if r.offline {
            json!({"store":"epic","app_id":r.id,"dlcs":v["game"]["dlcs"]})
        } else {
            self.games()?
                .into_iter()
                .find(|g| g["app_id"] == r.id)
                .context("app not found")?
        };
        for (dst, src) in [
            ("download_size_bytes", "download_size"),
            ("disk_size_bytes", "disk_size"),
            ("executable", "launch_exe"),
            ("version", "build_version"),
        ] {
            if !v["manifest"][src].is_null() {
                g[dst] = v["manifest"][src].clone();
            }
        }
        Ok(g)
    }
    fn transfer(&self) -> Result<Value> {
        let r = self.0.r;
        self.check_installation()?;
        let old = self.current();
        if r.op == "verify" {
            self.action(&["verify-game", &r.id])?;
            return Ok(json!({"app_id":r.id,"verified":true}));
        }
        if r.op == "update" {
            let games = self.games()?;
            let latest = games
                .iter()
                .find(|g| g["app_id"] == r.id)
                .and_then(|g| g["version"].as_str())
                .context("remote version unavailable")?;
            let installed = old["version"]
                .as_str()
                .context("missing installed version")?;
            if r.check || latest == installed {
                return Ok(
                    json!({"app_id":r.id,"update_available":installed!=latest,"updated":false,"old_version":installed,"new_version":latest}),
                );
            }
            self.action(&[
                "update",
                &r.id,
                "--platform",
                self.platform()?,
                "--skip-dlcs",
            ])?;
            ensure!(
                self.current()["version"] == latest,
                "Legendary did not register the requested version"
            );
        } else {
            let dir = std::path::absolute(
                r.out
                    .clone()
                    .unwrap_or_else(|| downloads("epic")[0].join(&r.id)),
            )?;
            self.action(&[
                "install",
                &r.id,
                "--base-path",
                dir.parent()
                    .and_then(Path::to_str)
                    .context("invalid output parent")?,
                "--game-folder",
                dir.file_name()
                    .and_then(|s| s.to_str())
                    .context("invalid output folder")?,
                "--platform",
                self.platform()?,
                "--skip-dlcs",
            ])?;
        }
        for id in &r.dlc {
            self.action(&["install", id, "--platform", self.platform()?, "--skip-dlcs"])?;
        }
        if r.overlay {
            self.action(&["eos-overlay", "install"])?;
        }
        let overlay = read(&self.config().join("overlay_install.json")).unwrap_or_default();
        let g = self.current();
        let dir = Path::new(
            g["install_path"]
                .as_str()
                .context("Legendary did not register installation")?,
        );
        ensure!(dir.is_dir(), "missing install directory");
        let launch = self.launch()?;
        let mut dlcs: Vec<String> = read(&dir.join(lib::ACQUIRE_MANIFEST_FILENAME))
            .ok()
            .and_then(|m| serde_json::from_value(m["downloaded_dlcs"].clone()).ok())
            .unwrap_or_default();
        dlcs.extend_from_slice(&r.dlc);
        dlcs.sort();
        dlcs.dedup();
        ensure!(
            !r.overlay
                || overlay["install_path"]
                    .as_str()
                    .is_some_and(|p| Path::new(p).is_dir()),
            "EOS overlay was not registered"
        );
        let mut m = manifest(
            dir,
            json!({"store":"epic","app_id":r.id,"title":g["title"],"platform":r.platform,"version":g["version"],"downloaded_dlcs":dlcs,"eos_overlay_path":overlay["install_path"],"executable":launch["executable"],"working_dir":launch["working_dir"],"launch_args":launch["args"],"launch_env":launch["env"],"redacted_auth_args":launch["redacted_auth_args"]}),
        )?;
        m["updated"] = json!(r.op == "update");
        Ok(m)
    }
    fn uninstall(&self) -> Result<Value> {
        let r = self.0.r;
        self.check_installation()?;
        ensure!(
            self.current()["install_path"].is_string(),
            "not registered with active Legendary profile"
        );
        self.action(&["uninstall", &r.id])?;
        ensure!(
            self.current().is_null(),
            "Legendary still lists the installation"
        );
        Ok(json!({"app_id":r.id,"uninstalled":true}))
    }
    fn launch(&self) -> Result<Value> {
        let r = self.0.r;
        let mut args = vec!["launch", &r.id, "--json", "--no-wine", "--dry-run"];
        if !r.fresh {
            args.push("--offline")
        } else {
            ensure!(
                self.current()["requires_ot"] != true,
                "Legendary would persist an ownership token"
            )
        }
        let v = self.query(&args, 60)?;
        let raw: Vec<String> = ["game_parameters", "user_parameters", "egl_parameters"]
            .iter()
            .flat_map(|k| v[*k].as_array().into_iter().flatten())
            .filter_map(|s| s.as_str().map(String::from))
            .collect();
        let (mut safe, removed) = lib::redact_launch_args(&raw);
        if r.fresh {
            let auth = raw
                .iter()
                .find(|s| {
                    s.strip_prefix("-AUTH_PASSWORD=")
                        .is_some_and(|v| !v.is_empty())
                })
                .context("no Epic exchange code returned")?;
            safe.extend([
                "-AUTH_LOGIN=unused".into(),
                auth.clone(),
                "-AUTH_TYPE=exchangecode".into(),
            ]);
        }
        let mut env = json!({});
        for (k, v) in v["environment"].as_object().into_iter().flatten() {
            if v.as_str()
                .is_some_and(|s| port_manifest::launch_env::safe_env_entry(k, s))
            {
                env[k] = v.clone();
            }
        }
        Ok(
            json!({"store":"epic","app_id":r.id,"install_dir":v["game_directory"],"executable":v["game_executable"].as_str().context("missing executable")?.replace('\\',"/"),"working_dir":v["working_directory"],"args":safe,"env":env,"offline":!r.fresh,"redacted_auth_args":!removed.is_empty()}),
        )
    }
}
