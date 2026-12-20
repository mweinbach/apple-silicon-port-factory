/// These entries belong to the Windows environment only. Runtime controls
/// are supplied by the trusted launcher, never by a storefront.
fn allows_launch_key(key: &str) -> bool {
    let key = key.to_ascii_uppercase();
    !key.is_empty()
        && key.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
        && ![
            "PORT_",
            "AW2_",
            "AW2ENV_",
            "DYLD_",
            "LD_",
            "METAL_",
            "MOLTENVK_",
            "VK_",
        ]
        .iter()
        .any(|prefix| key.starts_with(prefix))
        && !matches!(
            key.as_str(),
            "TRANSLATOR_HOME"
                | "HOME"
                | "TMPDIR"
                | "PATH"
                | "STEAM_APPID"
                | "STEAMAPPID"
                | "STEAMGAMEID"
        )
}

// Match both -flag=value and -flag value with the same credential vocabulary.
pub fn secret_name(name: &str) -> bool {
    let compact = name.to_ascii_lowercase().replace(['-', '_'], "");
    [
        "auth",
        "token",
        "password",
        "secret",
        "cookie",
        "credential",
        "exchangecode",
        "session",
        "apikey",
        "epicuserid",
        "epicusername",
        "epicaccountid",
        "epicdisplayname",
    ]
    .iter()
    .any(|word| compact.contains(word))
        || compact.ends_with("sid")
        || name.to_ascii_lowercase().starts_with("sid_")
}

pub fn safe_env_entry(key: &str, value: &str) -> bool {
    allows_launch_key(key)
        && !secret_name(key)
        && !value.contains(char::is_control)
        && !value.split_whitespace().any(|part| {
            let lower = part.to_ascii_lowercase();
            lower == "bearer"
                || lower.starts_with("eyj") && part.matches('.').count() == 2
                || secret_name(part)
        })
}
