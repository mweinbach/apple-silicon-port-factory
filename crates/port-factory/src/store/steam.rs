use super::*;
use lib::discovery::{cached_apps, libraries, steam_root, users};
use std::collections::{BTreeMap, BTreeSet};

pub struct Steam<'a>(pub &'a Profile<'a>);
type Gids = BTreeMap<String, String>;

fn gids(log: &str) -> Gids {
    let mut out = Gids::new();
    let mut depot = None;
    for line in log.lines() {
        if let Some(id) = line.trim().strip_prefix("Processing depot ") {
            depot = id
                .split_whitespace()
                .next()
                .and_then(|n| n.parse::<u32>().ok())
        }
        if let Some(gid) = line
            .trim()
            .strip_prefix("Manifest ")
            .and_then(|s| s.split_whitespace().next()?.parse::<u64>().ok())
        {
            if let Some(id) = depot.take() {
                out.insert(id.to_string(), gid.to_string());
            }
        }
    }
    out
}
fn local_installs() -> Vec<Value> {
    let mut games = Vec::new();
    for dir in libraries(&steam_root()) {
        for f in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let name = f.file_name();
            let name = name.to_string_lossy();
            if !name.starts_with("appmanifest_") || !name.ends_with(".acf") {
                continue;
            }
            let raw = lib::parse_vdf(&fs::read_to_string(f.path()).unwrap_or_default());
            let Some(s) = raw.get("AppState") else {
                continue;
            };
            let (Some(id), Some(folder)) = (s.get_str("appid"), s.get_str("installdir")) else {
                continue;
            };
            let game = dir.join("common").join(folder);
            if game.is_dir() {
                games.push(json!({"store":"steam","app_id":id,"title":s.get_str("name"),"install_path":game,"version":s.get_str("buildid"),"platforms":[],"installed":true}));
            }
        }
    }
    for dir in downloads("steam").iter().flat_map(|d| directories(d)) {
        let m = read(&dir.join(lib::ACQUIRE_MANIFEST_FILENAME)).unwrap_or_default();
        let stamp = fs::read_to_string(dir.join(".port-factory-game.tsv")).unwrap_or_default();
        let field = |key: &str| {
            stamp
                .lines()
                .filter_map(|s| s.split_once('\t'))
                .find(|(k, _)| *k == key)
                .map(|(_, v)| v)
        };
        let txt = fs::read_to_string(dir.join("steam_appid.txt")).unwrap_or_default();
        let id = m["app_id"]
            .as_str()
            .or_else(|| field("app_id"))
            .unwrap_or(txt.trim());
        if id.parse::<u32>().is_err() {
            continue;
        }
        games.push(json!({"store":"steam","app_id":id,"title":m["title"].as_str().or_else(||field("title")).or_else(||dir.file_name()?.to_str()),"install_path":dir,"version":m["version"],"platform":m["platform"],"executable":m["executable"],"installed":true}));
    }
    games
}
impl Steam<'_> {
    fn identity(&self) -> (Option<String>, Option<String>, bool) {
        let r = self.0.r;
        let s = read(&self.0.dir.join("session.json")).unwrap_or_default();
        let name = s["username"]
            .as_str()
            .map(String::from)
            .or_else(|| r.user.clone())
            .or_else(steam_user);
        let id = r
            .steam_id
            .clone()
            .or_else(|| s["steam_id64"].as_str().map(String::from));
        let all = users(&steam_root());
        let local = all.iter().find(|(u, _, _)| {
            id.as_ref().map_or_else(
                || {
                    name.as_ref()
                        .is_none_or(|n| u.account_name.eq_ignore_ascii_case(n))
                },
                |i| *i == u.steam_id64,
            )
        });
        (
            name.or_else(|| Some(local?.0.account_name.clone())),
            id.or_else(|| Some(local?.0.steam_id64.clone())),
            local.is_some_and(|v| v.2),
        )
    }
    fn session(&self) -> PathBuf {
        self.0.dir.join("depot-home")
    }
    fn invoke(&self, id: &str, dir: &Path, probe: bool, depots: &[String]) -> Result<String> {
        let r = self.0.r;
        let login = r.op == "login";
        let mut qr = r.qr;
        let mut username = self.identity().0;
        let home = std::path::absolute(self.session())?;
        if qr && self.0.dir.join("session.json").exists() {
            bail!("profile already signed in. Log out or select a different profile")
        }
        private(&home.join("Library/Application Support"))?;
        let bin = lib::find_depot_downloader().context("install depot-downloader first")?;
        let mut attempted = false;
        loop {
            let mut cmd = Command::new(&bin);
            cmd.env("CFFIXED_USER_HOME", &home)
                .env("HOME", &home)
                .current_dir(&home)
                .args([
                    "-app",
                    id,
                    "-os",
                    if r.platform == "mac" {
                        "macos"
                    } else {
                        &r.platform
                    },
                    "-osarch",
                    "64",
                    "-branch",
                    r.branch.as_deref().unwrap_or("public"),
                    "-dir",
                ])
                .arg(std::path::absolute(dir)?);
            if probe {
                cmd.arg("-manifest-only");
            } else if r.validate || r.op == "verify" {
                cmd.arg("-validate");
            }
            if !depots.is_empty() {
                cmd.arg("-depot").args(depots);
            }
            if qr {
                cmd.args(["-qr", "-remember-password"]);
            } else if let Some(user) = &username {
                identifier(user)?;
                cmd.args(["-username", user, "-remember-password"]);
            }
            let input = if r.password && !qr && !attempted {
                Input::Inherit
            } else {
                Input::None
            };
            progress(
                r,
                if probe { "manifest" } else { "download" },
                None,
                None,
                None,
            );
            let (ok, text) = run(
                &mut cmd,
                r,
                input,
                match r.op.as_str() {
                    "status" => 10,
                    "login" => 180,
                    _ => 0,
                },
                true,
            )?;
            if qr {
                if let Some(user) = lib::download::parse_qr_cached_username(&text).or_else(|| {
                    ok.then(|| catalog::credentials(&home, ""))
                        .flatten()
                        .map(|pair| pair.0)
                }) {
                    username = Some(user);
                    qr = false;
                    if !ok && !attempted {
                        attempted = true;
                        continue;
                    }
                }
            }
            ensure!(
                !text.contains("Trying public branch"),
                "DepotDownloader fell back to public. Requested branch unavailable"
            );
            ensure!(
                ok,
                "DepotDownloader failed. Check login, entitlement and branch"
            );
            if login || r.qr || r.password {
                let user = username
                    .as_deref()
                    .filter(|_| !qr)
                    .context("could not confirm Steam username")?;
                let token = catalog::session_token(&home, user)
                    .context("DepotDownloader did not cache the profile session")?;
                let id = catalog::subject(&token)
                    .or_else(|| r.steam_id.clone())
                    .or_else(|| {
                        users(&steam_root())
                            .into_iter()
                            .find(|v| v.0.account_name.eq_ignore_ascii_case(user))
                            .map(|v| v.0.steam_id64)
                    });
                ensure!(
                    r.steam_id.is_none() || r.steam_id == id,
                    "SteamID does not match login"
                );
                self.0.save(json!({"username":user,"steam_id64":id}))?;
            }
            return Ok(text);
        }
    }
    fn probe(&self) -> Result<()> {
        let t = temp()?;
        self.invoke("228980", t.path(), true, &[])?;
        Ok(())
    }
    fn path(&self) -> PathBuf {
        let r = self.0.r;
        r.out
            .clone()
            .or_else(|| {
                local_installs().iter().find_map(|g| {
                    let dir = PathBuf::from(g["install_path"].as_str()?);
                    (g["app_id"] == r.id
                        && downloads("steam")
                            .iter()
                            .any(|p| Some(p.as_path()) == dir.parent()))
                    .then_some(dir)
                })
            })
            .unwrap_or_else(|| lib::default_steam_downloads_dir().join(&r.id))
    }
    // Public PICS metadata mirror. No account identity or credentials are forwarded.
    fn metadata(&self) -> Result<Value> {
        let r = self.0.r;
        let id = r.id.parse::<u32>()?;
        let local = appinfo::read_apps(&steam_root(), &BTreeSet::from([id]), false)
            .and_then(|mut m| m.remove(&id));
        if r.offline {
            let mut app = local.context("no cached appinfo")?;
            app["source"] = json!("local-cache");
            return Ok(app);
        }
        let data = output(
            catalog::curl().arg(format!(
                "https://api.steamcmd.net/v1/info/{}",
                r.id.parse::<u32>()?
            )),
            r,
            Input::None,
            20,
        );
        let data = match data {
            Ok(d) => d,
            Err(e) => {
                let mut app = local.ok_or(e)?;
                app["source"] = json!("local-cache");
                return Ok(app);
            }
        };
        let app = &data["data"][&r.id];
        ensure!(app["common"].is_object(), "public app metadata unavailable");
        let mut app = app.clone();
        app["source"] = json!("steamcmd.net");
        Ok(app)
    }
    pub fn download(&self, prepare: bool) -> Result<Value> {
        let r = self.0.r;
        let dir = self.path();
        if r.dry {
            return Ok(json!({"app_id":r.id,"install_path":dir,"dry_run":true}));
        }
        let old = read(&dir.join(lib::ACQUIRE_MANIFEST_FILENAME)).unwrap_or_default();
        if !old.is_null() {
            ensure!(
                old["store"] == "steam" && old["app_id"] == r.id,
                "installation belongs to a different app"
            );
        }
        let mut req = r.clone();
        if req.branch.is_none() {
            req.branch = old["branch"].as_str().map(String::from)
        }
        if let Some(b) = &req.branch {
            identifier(b)?;
        }
        if req.dlc.is_empty() {
            req.dlc = serde_json::from_value(old["downloaded_dlcs"].clone()).unwrap_or_default();
        }
        if req.platform == "mac" {
            req.platform = "macos".into();
        }
        let profile = Profile::new(&req)?;
        let backend = Steam(&profile);
        let mut depots: Vec<String> =
            serde_json::from_value(old["selected_depots"].clone()).unwrap_or_default();
        ensure!(
            depots.iter().all(|s| s.parse::<u32>().is_ok()),
            "invalid saved depots"
        );
        let mut meta = Value::Null;
        if !r.dlc.is_empty() {
            meta = self.metadata()?;
            let mut found = BTreeSet::new();
            depots.clear();
            for (id, v) in meta["depots"]
                .as_object()
                .context("missing depot metadata")?
            {
                if id.parse::<u32>().is_err() {
                    continue;
                }
                let cfg = &v["config"];
                if cfg["oslist"]
                    .as_str()
                    .is_some_and(|s| !s.split(',').any(|p| p == req.platform))
                    || cfg["lowviolence"] == "1"
                    || cfg["osarch"].as_str().is_some_and(|s| s != "64")
                    || cfg["language"].as_str().is_some_and(|s| s != "english")
                {
                    continue;
                }
                if let Some(dlc) = v["dlcappid"].as_str() {
                    if !r.dlc.iter().any(|s| s == dlc) {
                        continue;
                    }
                    found.insert(dlc);
                }
                depots.push(id.clone());
            }
            ensure!(
                r.dlc.iter().all(|s| found.contains(s.as_str())),
                "requested DLC has no matching platform depot"
            );
        }
        if r.op == "update" {
            ensure!(dir.is_dir(), "missing installation");
            let t = temp()?;
            let log = backend.invoke(&r.id, t.path(), true, &depots)?;
            let latest = gids(&log);
            ensure!(!latest.is_empty(), "no current depot manifest IDs");
            let previous = if old["manifest_gids"].is_object() {
                old["manifest_gids"].clone()
            } else {
                let mut prev = json!({});
                for depot in old["depots"].as_array().into_iter().flatten() {
                    if let Some(id) = depot["depot_id"].as_str() {
                        prev[id] = depot["manifest_gid"].clone();
                    }
                }
                prev
            };
            let changed = previous != json!(latest);
            if r.check || !changed {
                return Ok(
                    json!({"app_id":r.id,"updated":false,"update_available":changed,"manifest_gids":latest,"previous":previous}),
                );
            }
        }
        if r.op == "verify" {
            ensure!(dir.is_dir(), "missing installation");
        }
        fs::create_dir_all(&dir)?;
        let log = if r.op == "update" && (req.qr || req.password) {
            let mut transfer = req.clone();
            transfer.qr = false;
            transfer.password = false;
            Steam(&Profile::new(&transfer)?).invoke(&r.id, &dir, false, &depots)?
        } else {
            backend.invoke(&r.id, &dir, false, &depots)?
        };
        let ids = gids(&log);
        ensure!(
            !ids.is_empty() && depots.iter().all(|id| ids.contains_key(id)),
            "missing or inaccessible depot manifests"
        );
        if meta.is_null() {
            meta = self.metadata().unwrap_or_default();
        }
        let title = meta["common"]["name"]
            .as_str()
            .or_else(|| old["title"].as_str())
            .map(String::from)
            .unwrap_or_else(|| format!("Steam App {}", r.id));
        let branch = req.branch.as_deref().unwrap_or("public");
        let build = &meta["depots"]["branches"][branch]["buildid"];
        // A mirror can provide names and sizes, but cannot choose what runs.
        let local_launch = if meta["source"] == "local-cache" {
            meta["config"]["launch"].clone()
        } else {
            let id = r.id.parse::<u32>()?;
            appinfo::read_apps(&steam_root(), &BTreeSet::from([id]), false)
                .and_then(|mut m| m.remove(&id))
                .map(|v| v["config"]["launch"].clone())
                .unwrap_or_default()
        };
        let launch = local_launch
            .as_object()
            .into_iter()
            .flat_map(|m| m.values())
            .find(|item| {
                item["executable"]
                    .as_str()
                    .and_then(|rel| lib::build_plan::valid_exe(&dir, rel))
                    .is_some()
            });
        let declared =
            launch.and_then(|v| lib::build_plan::valid_exe(&dir, v["executable"].as_str()?));
        let exe = declared
            .or_else(|| {
                crate::scanner::collect_pe_files(&dir)
                    .ok()
                    .and_then(|v| crate::audit_game::select_primary_exe(&dir, &v, None))
            })
            .and_then(|p| p.strip_prefix(&dir).ok().map(Path::to_owned));
        let args = port_manifest::GameManifest {
            args: launch
                .and_then(|v| v["arguments"].as_str())
                .map(String::from),
            ..Default::default()
        }
        .split_args();
        let cwd = exe
            .as_deref()
            .and_then(Path::parent)
            .and_then(Path::to_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(".");
        if prepare {
            lib::apply_post_install(&dir, &r.id, &dir)?;
        }
        let mut m = manifest(
            &dir,
            json!({"store":"steam","app_id":r.id,"title":title,"version":build,"build_id":build,"build_source":meta["source"],"platform":r.platform,"branch":branch,"manifest_gids":ids,"selected_depots":depots,"downloaded_depots":ids.keys().collect::<Vec<_>>(),"downloaded_dlcs":req.dlc,"executable":exe,"working_dir":cwd,"launch_args":args,"launch_env":{}}),
        )?;
        m["updated"] = json!(r.op == "update");
        if meta.is_null() {
            m["warnings"] = json!(["public build metadata unavailable"]);
        }
        Ok(m)
    }
}
impl StoreBackend for Steam<'_> {
    fn status(&self) -> Value {
        let r = self.0.r;
        let (name, id, remembered) = self.identity();
        let installed = lib::find_depot_downloader().is_some();
        let cached = name
            .as_deref()
            .and_then(|n| catalog::session_token(&self.session(), n))
            .is_some();
        let state = if cached && r.offline {
            "offline"
        } else if cached && installed {
            match self.probe() {
                Ok(()) => "authenticated",
                Err(e) if e.to_string() == "timed_out" => "timed_out",
                Err(_) => "logged_out",
            }
        } else if remembered {
            "local_client_remembered"
        } else {
            "logged_out"
        };
        json!({"store":"steam","account":self.0.name,"username":name,"steam_id64":id,"offline":r.offline,"tool_installed":installed,"logged_in":state=="authenticated","state":state,"local_client_remembered":remembered})
    }
    fn accounts(&self) -> Result<Value> {
        let local:Vec<_>=users(&steam_root()).iter().map(|(u,_,_)|json!({"username":u.account_name,"steam_id64":u.steam_id64,"most_recent":u.most_recent})).collect();
        Ok(
            json!({"store":"steam","active":self.0.name,"accounts":self.0.known(),"local_users":local}),
        )
    }
    fn login(&self) -> Result<Value> {
        let r = self.0.r;
        ensure!(
            r.qr || (r.password && self.identity().0.is_some()),
            "use --qr or --user NAME --password-stdin"
        );
        self.probe()?;
        let (name, id, _) = self.identity();
        Ok(
            json!({"store":"steam","username":name,"account":self.0.name,"steam_id64":id,"logged_in":true}),
        )
    }
    fn logout(&self) -> Result<Value> {
        let dir = self.session();
        if dir.try_exists()? {
            fs::remove_dir_all(dir)?;
        }
        self.0.clear()
    }
    fn owned(&self) -> Result<Value> {
        let r = self.0.r;
        let (user, id, _) = self.identity();
        let installs = local_installs();
        let mut warnings = Vec::new();
        let remote = if r.offline {
            warnings.push("offline".into());
            None
        } else if let Some(id) = id.as_deref() {
            let token = user
                .as_deref()
                .and_then(|u| catalog::session_token(&self.session(), u));
            catalog::SteamCatalogProvider {
                request: r,
                steam_id: id,
            }
            .list(token.as_deref(), &mut warnings)
        } else {
            warnings.push("no SteamID64. Log in or provide --steam-id".into());
            None
        };
        let complete = remote.is_some();
        let mut games = remote.unwrap_or_else(|| {
            warnings.push("account-local cache only. Ownership is unverified".into());
            let mut apps = BTreeMap::new();
            if let Some(id) =
                id.and_then(|id| id.parse::<u64>().ok()?.checked_sub(76561197960265728))
            {
                cached_apps(&steam_root(), &id.to_string(), &mut apps);
            }
            apps.values()
                .map(|a| {
                    json!({"store":"steam","app_id":a.app_id.to_string(),"title":a.title,
                    "playtime_minutes":a.playtime_minutes,"platforms":[]})
                })
                .collect()
        });
        let ids = games
            .iter()
            .filter_map(|g| g["app_id"].as_str()?.parse().ok())
            .collect();
        let common = appinfo::read_apps(&steam_root(), &ids, true).unwrap_or_default();
        for g in &mut games {
            if let Some(info) = g["app_id"]
                .as_str()
                .and_then(|s| s.parse().ok())
                .and_then(|id| common.get(&id))
            {
                if let Some(list) = info["oslist"].as_str() {
                    g["platforms"] = json!(list.split_terminator(',').collect::<Vec<_>>());
                }
                if info["name"].is_string()
                    && (!complete
                        || g["title"]
                            .as_str()
                            .is_some_and(|s| s.starts_with("Steam App ")))
                {
                    g["title"] = info["name"].clone();
                }
            }
            let install = installs.iter().find(|v| v["app_id"] == g["app_id"]);
            g["installed"] = json!(install.is_some());
            if let Some(i) = install {
                g["install_path"] = i["install_path"].clone();
                g["executable"] = i["executable"].clone();
                g["version"] = i["version"].clone();
                if !complete
                    || g["title"]
                        .as_str()
                        .is_some_and(|s| s.starts_with("Steam App "))
                {
                    g["title"] = i["title"].clone();
                }
            }
        }
        Ok(r.listing(
            if complete { "steam-api" } else { "local-cache" },
            complete,
            warnings,
            games,
        ))
    }
    fn installed(&self) -> Result<Value> {
        Ok(self
            .0
            .r
            .listing("local-cache", true, vec![], local_installs()))
    }
    fn info(&self) -> Result<Value> {
        let r = self.0.r;
        let m = match self.metadata() {
            Ok(m) => m,
            Err(e) if r.offline => {
                return local_installs()
                    .into_iter()
                    .find(|g| g["app_id"] == r.id)
                    .ok_or(e)
            }
            Err(e) => return Err(e),
        };
        let dlcs: Vec<_> = m["extended"]["listofdlc"]
            .as_str()
            .unwrap_or_default()
            .split(',')
            .filter(|s| s.parse::<u32>().is_ok())
            .map(|id| json!({"app_id":id,"owned":null}))
            .collect();
        Ok(
            json!({"store":"steam","app_id":r.id,"source":m["source"],"title":m["common"]["name"],"platforms":m["common"]["oslist"].as_str().unwrap_or_default().split_terminator(',').collect::<Vec<_>>(),"dlcs":dlcs,"depots":m["depots"]}),
        )
    }
    fn transfer(&self) -> Result<Value> {
        self.download(true)
    }
    fn uninstall(&self) -> Result<Value> {
        let dir = self.path();
        let m = read(&dir.join(lib::ACQUIRE_MANIFEST_FILENAME))?;
        ensure!(
            m["store"] == "steam" && m["app_id"] == self.0.r.id && !dir.is_symlink(),
            "not a managed Steam installation"
        );
        let canonical = dir.canonicalize()?;
        ensure!(
            downloads("steam").iter().any(|root| !root.is_symlink()
                && root
                    .canonicalize()
                    .is_ok_and(|d| Some(d.as_path()) == canonical.parent())),
            "refusing to remove outside the managed Steam directory"
        );
        fs::remove_dir_all(canonical)?;
        Ok(json!({"uninstalled":true,"app_id":self.0.r.id}))
    }
    fn launch(&self) -> Result<Value> {
        let dir = self.path();
        let m = lib::load_acquire_manifest_in_dir(&dir)?.context("missing acquisition manifest")?;
        ensure!(
            m.store == "steam" && m.app_id == self.0.r.id,
            "manifest identity mismatch"
        );
        Ok(
            json!({"store":"steam","app_id":m.app_id,"install_dir":dir,"executable":m.executable,"working_dir":m.working_dir,"args":m.launch_args,"env":m.launch_env}),
        )
    }
}
