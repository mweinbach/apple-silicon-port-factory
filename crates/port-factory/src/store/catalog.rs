//! SteamKit in DepotDownloader owns QR challenge creation and polling.
//! Decode only its dedicated profile's documented LoginTokens map (field 4).
use super::*;
use crate::bundle_codesign::{base64_encode, base64_url_decode_no_pad};
use std::io::Read;

fn varint(data: &mut &[u8]) -> Option<usize> {
    let mut n = 0;
    for shift in (0..64).step_by(7) {
        let (&byte, rest) = data.split_first()?;
        *data = rest;
        n |= ((byte & 127) as usize).checked_shl(shift)?;
        if byte < 128 {
            return Some(n);
        }
    }
    None
}
fn field<'a>(data: &mut &'a [u8]) -> Option<(usize, &'a [u8])> {
    let key = varint(data)?;
    if key & 7 != 2 {
        return None;
    }
    let len = varint(data)?;
    let (value, rest) = data.split_at_checked(len)?;
    *data = rest;
    Some((key >> 3, value))
}
fn login_token(mut data: &[u8], user: &str) -> Option<(String, String)> {
    while let Some((4, mut pair)) =
        std::iter::from_fn(|| field(&mut data)).find(|(tag, _)| *tag == 4)
    {
        let (1, key) = field(&mut pair)? else {
            return None;
        };
        let (2, token) = field(&mut pair)? else {
            return None;
        };
        if user.is_empty() || key.eq_ignore_ascii_case(user.as_bytes()) {
            return Some((
                String::from_utf8(key.into()).ok()?,
                String::from_utf8(token.into()).ok()?,
            ));
        }
    }
    None
}
pub fn session_token(profile: &Path, user: &str) -> Option<String> {
    Some(credentials(profile, user)?.1)
}
pub fn credentials(profile: &Path, user: &str) -> Option<(String, String)> {
    let mut dirs = vec![profile.join("Library/Application Support/IsolatedStorage")];
    for _ in 0..3 {
        dirs = dirs.iter().flat_map(|d| directories(d)).collect();
    }
    for dir in dirs {
        let file = dir.join("AssemFiles/account.config");
        if file.is_symlink() || !file.is_file() {
            continue;
        }
        let mut data = Vec::new();
        crate::zlib::Decoder::new(fs::File::open(file).ok()?, crate::zlib::RAW_WBITS)
            .ok()?
            .take(4 * 1024 * 1024)
            .read_to_end(&mut data)
            .ok()?;
        if let Some(token) = login_token(&data, user) {
            return Some(token);
        }
    }
    None
}
pub fn subject(token: &str) -> Option<String> {
    let body = base64_url_decode_no_pad(token.split('.').nth(1)?).ok()?;
    let val: Value = serde_json::from_slice(&body).ok()?;
    Some(val["sub"].as_str()?.parse::<u64>().ok()?.to_string())
}
// CAuthentication_AccessToken_GenerateForApp_Request: string refresh_token = 1,
// fixed64 steamid = 2. No token rotation. SteamKit's .proto is the wire contract.
fn generate_request(token: &str, id: u64) -> Vec<u8> {
    let mut data = vec![10];
    let mut n = token.len();
    while n >= 128 {
        data.push(n as u8 | 128);
        n >>= 7;
    }
    data.push(n as u8);
    data.extend_from_slice(token.as_bytes());
    data.push(17);
    data.extend_from_slice(&id.to_le_bytes());
    data
}
pub fn curl() -> Command {
    let mut cmd = Command::new("/usr/bin/curl");
    cmd.args(["-q", "-fsS", "--proto", "=https", "--max-time", "15"]);
    cmd
}
pub struct SteamCatalogProvider<'a> {
    pub request: &'a Request,
    pub steam_id: &'a str,
}
impl SteamCatalogProvider<'_> {
    fn access(&self, token: &str) -> Result<String> {
        ensure!(
            subject(token).as_deref() == Some(self.steam_id),
            "SteamID does not match this session"
        );
        let encoded = base64_encode(&generate_request(token, self.steam_id.parse()?));
        let data = output(
            curl().args([
                "--data-urlencode",
                "input_protobuf_encoded@-",
                "https://api.steampowered.com/IAuthenticationService/GenerateAccessTokenForApp/v1/",
            ]),
            self.request,
            Input::Bytes(encoded.as_bytes()),
            20,
        )?;
        Ok(data["response"]["access_token"]
            .as_str()
            .filter(|s| !s.is_empty())
            .context("Steam access token unavailable")?
            .into())
    }
    fn owned_request(&self, kind: &str) -> Result<Command> {
        let url = format!(
            "https://api.steampowered.com/IPlayerService/GetOwnedGames/v1/?steamid={}&include_appinfo=1&include_played_free_games=1",
            self.steam_id.parse::<u64>()?
        );
        let mut cmd = curl();
        cmd.args(["-G", "--data-urlencode", &format!("{kind}@-"), &url]);
        Ok(cmd)
    }
    fn query(&self, kind: &str, credential: &str) -> Result<Vec<Value>> {
        let data = output(
            &mut self.owned_request(kind)?,
            self.request,
            Input::Bytes(credential.as_bytes()),
            20,
        )?;
        parse_games(&data)
    }
    pub fn list(&self, refresh: Option<&str>, warnings: &mut Vec<String>) -> Option<Vec<Value>> {
        if let Some(token) = refresh {
            match self
                .access(token)
                .and_then(|s| self.query("access_token", &s))
            {
                Ok(g) => return Some(g),
                Err(_) => warnings.push("Steam session exchange or GetOwnedGames failed".into()),
            }
        } else {
            warnings.push("no active DepotDownloader session".into())
        }
        if let Some(key) = ["PORT_STEAM_WEB_API_KEY", "PORT_STEAM_API_KEY"]
            .iter()
            .find_map(|k| std::env::var(k).ok().filter(|s| !s.is_empty()))
        {
            match self.query("key", &key) {
                Ok(g) => return Some(g),
                Err(_) => {
                    warnings.push("GetOwnedGames failed with API key or library is private".into())
                }
            }
        } else {
            warnings.push("no Steam Web API key configured".into())
        }
        None
    }
}
fn parse_games(data: &Value) -> Result<Vec<Value>> {
    let r = &data["response"];
    let count = r["game_count"]
        .as_u64()
        .context("GetOwnedGames unavailable")?;
    let rows = r["games"].as_array().map(Vec::as_slice).unwrap_or_default();
    ensure!(
        rows.len() as u64 == count,
        "incomplete GetOwnedGames response"
    );
    rows.iter().map(|g|{
 let id=g["appid"].as_u64().context("missing appid")?;
 Ok(json!({"store":"steam","app_id":id.to_string(),"title":g["name"].as_str().map(String::from).unwrap_or_else(||format!("Steam App {id}")),"playtime_minutes":g["playtime_forever"],"platforms":[],"icon":g["img_icon_url"]}))
 }).collect()
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn auth_wire() {
        assert_eq!(
            login_token(b"\x12\x00\x22\x08\x0a\x01a\x12\x03abc", "A")
                .map(|pair| pair.1)
                .as_deref(),
            Some("abc")
        );
        assert_eq!(
            generate_request("abc", 0x0102030405060708),
            b"\x0a\x03abc\x11\x08\x07\x06\x05\x04\x03\x02\x01"
        );
        assert_eq!(&generate_request(&"x".repeat(300), 42)[..3], &[10, 172, 2]);
    }
    #[test]
    fn catalog_auth_modes_read_credentials_from_stdin_without_client() {
        let steam_id = (76_561_197_960_265_728_u64 + 1).to_string();
        let request = Request::parse(
            &[
                "list-owned",
                "--store",
                "steam",
                "--steam-id",
                steam_id.as_str(),
            ]
            .map(str::to_owned),
        )
        .unwrap();
        let provider = SteamCatalogProvider {
            request: &request,
            steam_id: request.steam_id.as_deref().unwrap(),
        };
        for kind in ["access_token", "key"] {
            let cmd = provider.owned_request(kind).unwrap();
            let args = cmd
                .get_args()
                .map(|a| a.to_str().unwrap())
                .collect::<Vec<_>>();
            assert!(args.contains(&format!("{kind}@-").as_str()));
            assert!(args
                .last()
                .unwrap()
                .contains(&format!("steamid={steam_id}&include_appinfo=1")));
        }
    }
    #[test]
    fn base64_and_jwt_subject() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"\xfb\xff\xfe"), "+//+");
        assert_eq!(base64_url_decode_no_pad("").unwrap(), b"");
        assert_eq!(base64_url_decode_no_pad("Zg").unwrap(), b"f");
        assert_eq!(base64_url_decode_no_pad("Zm8").unwrap(), b"fo");
        assert_eq!(base64_url_decode_no_pad("-__-").unwrap(), b"\xfb\xff\xfe");
        assert!(base64_url_decode_no_pad("Zg==").is_err());
        assert!(base64_url_decode_no_pad("Z").is_err());
        assert!(base64_url_decode_no_pad("Zh").is_err());
        assert!(base64_url_decode_no_pad("Zm 8").is_err());
        assert!(base64_url_decode_no_pad("+//+").is_err());
        // {"sub":"7"} -> eyJzdWIiOiI3In0 (unpadded, exercises 3-char remainder)
        assert_eq!(subject("hdr.eyJzdWIiOiI3In0.sig").as_deref(), Some("7"));
    }

    #[test]
    fn owned_response() {
        assert!(parse_games(&json!({"response":{}})).is_err());
        assert!(parse_games(&json!({"response":{"game_count":2,"games":[]}})).is_err());
        assert_eq!(
            parse_games(
                &json!({"response":{"game_count":1,"games":[{"appid":123,"name":"Example"}]}})
            )
            .unwrap()[0]["app_id"],
            "123"
        );
    }
}
