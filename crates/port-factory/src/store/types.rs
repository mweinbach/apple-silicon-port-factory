use super::*;

#[derive(Default, Clone)]
pub struct Request {
    pub op: String,
    pub store: String,
    pub id: String,
    pub user: Option<String>,
    pub steam_id: Option<String>,
    pub platform: String,
    pub branch: Option<String>,
    pub out: Option<PathBuf>,
    pub dlc: Vec<String>,
    pub offline: bool,
    pub qr: bool,
    pub code: bool,
    pub password: bool,
    pub fresh: bool,
    pub check: bool,
    pub validate: bool,
    pub overlay: bool,
    pub dry: bool,
    pub progress: bool,
    pub limit: Option<usize>,
    pub offset: usize,
    pub archive: Option<PathBuf>,
    pub digest: Option<String>,
    pub version: Option<String>,
}
pub fn identifier(s: &str) -> Result<()> {
    ensure!(
        lib::is_valid_app_id(s) && s.trim() == s && !s.starts_with(['.', '-']),
        "invalid account or app identifier"
    );
    Ok(())
}
impl Request {
    pub fn parse(args: &[String]) -> Result<Self> {
        let mut it = args.iter();
        let mut r = Request {
            op: it.next().context("missing store operation")?.clone(),
            platform: "windows".into(),
            ..Default::default()
        };
        while let Some(arg) = it.next() {
            let mut val = || {
                it.next()
                    .filter(|s| !s.starts_with('-'))
                    .cloned()
                    .context("missing option value")
            };
            match arg.as_str() {
                "--store" => r.store = val()?,
                "--user" | "--account" | "--username" | "-u" => r.user = Some(val()?),
                "--steam-id" => r.steam_id = Some(val()?),
                "--platform" => r.platform = val()?.to_lowercase(),
                "--branch" | "-b" => r.branch = Some(val()?),
                "--out" | "--dir" | "-o" => r.out = Some(val()?.into()),
                "--dlc" => r.dlc.extend(val()?.split(',').map(String::from)),
                "--archive" => r.archive = Some(val()?.into()),
                "--version" => r.version = Some(val()?),
                "--sha256" => r.digest = Some(val()?),
                "--offline" => r.offline = true,
                "--qr" => r.qr = true,
                "--code-stdin" => r.code = true,
                "--password-stdin" => r.password = true,
                "--branch-password-stdin" => {
                    bail!("DepotDownloader requires branch passwords in argv. Private branches are unavailable")
                }
                "--fresh-auth" => r.fresh = true,
                "--check-only" => r.check = true,
                "--validate" | "--repair" => r.validate = true,
                "--with-eos-overlay" => r.overlay = true,
                "--dry-run" => r.dry = true,
                "--progress-json" => r.progress = true,
                "--json" => (),
                "--limit" => r.limit = Some(val()?.parse()?),
                "--offset" => r.offset = val()?.parse()?,
                s if !s.starts_with('-') && r.id.is_empty() => r.id = s.into(),
                _ => bail!("unknown argument. Credentials must be supplied on stdin"),
            }
        }
        ensure!(
            !r.dry
                || (r.store == "steam"
                    && matches!(r.op.as_str(), "download" | "verify" | "update")),
            "dry run only supports Steam transfers"
        );
        ensure!(
            !r.qr
                || (r.store == "steam"
                    && !r.password
                    && matches!(r.op.as_str(), "login" | "download" | "update" | "verify")),
            "invalid QR login options"
        );
        ensure!(
            !r.password
                || (r.store == "steam"
                    && matches!(r.op.as_str(), "login" | "download" | "update" | "verify")),
            "invalid password input options"
        );
        ensure!(
            !r.code || (r.store == "epic" && r.op == "login"),
            "invalid code input options"
        );
        let multi = matches!(
            r.op.as_str(),
            "status" | "accounts" | "list-owned" | "list-installed"
        );
        if r.store.is_empty() && multi {
            r.store = "all".into();
        }
        if r.op == "install-tool" {
            return Ok(r);
        }
        ensure!(
            matches!(r.store.as_str(), "steam" | "epic") || (multi && r.store == "all"),
            "select --store steam or epic"
        );
        if r.op == "switch-account" && r.user.is_none() {
            r.user = Some(std::mem::take(&mut r.id));
        }
        if let Some(u) = &r.user {
            identifier(u)?;
        }
        if let Some(id) = &r.steam_id {
            ensure!(
                id.parse::<u64>()?
                    .checked_sub(76561197960265728)
                    .is_some_and(|x| x > 0 && x <= u32::MAX as u64),
                "invalid SteamID64"
            );
        }
        if let Some(branch) = &r.branch {
            identifier(branch)?;
        }
        ensure!(
            matches!(r.platform.as_str(), "windows" | "mac" | "macos" | "linux"),
            "unsupported platform"
        );
        if !multi && !matches!(r.op.as_str(), "login" | "logout" | "switch-account") {
            for id in std::iter::once(&r.id).chain(&r.dlc) {
                identifier(id)?;
                if r.store == "steam" {
                    ensure!(id.parse::<u32>()? > 0, "invalid AppID");
                }
            }
        } else {
            ensure!(r.id.is_empty(), "unexpected argument");
        }
        ensure!(
            !r.fresh || (r.store == "epic" && r.op == "launch-args" && !r.offline),
            "fresh auth requires Epic launch-args online"
        );
        ensure!(!r.check || r.op == "update", "--check-only requires update");
        ensure!(!r.overlay || r.store == "epic", "EOS overlay requires Epic");
        ensure!(
            r.branch.is_none() || r.store == "steam",
            "branches require Steam"
        );
        ensure!(
            !r.offline
                || multi
                || matches!(
                    r.op.as_str(),
                    "launch-args" | "logout" | "switch-account" | "info" | "dlc" | "uninstall"
                ),
            "operation requires network"
        );
        Ok(r)
    }
    pub fn listing(
        &self,
        source: &str,
        complete: bool,
        warnings: Vec<String>,
        games: Vec<Value>,
    ) -> Value {
        let total = games.len();
        let games: Vec<_> = games
            .into_iter()
            .skip(self.offset)
            .take(self.limit.unwrap_or(usize::MAX))
            .map(|mut game| {
                let platforms = crate::compatibility::listing(&self.store, &game);
                game["compatibility"] = json!(platforms);
                game
            })
            .collect();
        json!({"store":self.store,"source":source,"is_complete":complete,"warnings":warnings,"total":total,"offset":self.offset,"games":games})
    }
}
pub trait StoreBackend {
    fn status(&self) -> Value;
    fn accounts(&self) -> Result<Value>;
    fn login(&self) -> Result<Value>;
    fn logout(&self) -> Result<Value>;
    fn owned(&self) -> Result<Value>;
    fn installed(&self) -> Result<Value>;
    fn info(&self) -> Result<Value>;
    fn transfer(&self) -> Result<Value>;
    fn uninstall(&self) -> Result<Value>;
    fn launch(&self) -> Result<Value>;
}
