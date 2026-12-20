// Shared by the standalone launcher and direct port-runner launches.
// Only the read-only fallbacks may point into Resources.
use std::{
    env,
    path::{Path, PathBuf},
};

/// Local diagnostics are a checkout convenience only for Cargo-built binaries.
pub fn development_output() -> Option<PathBuf> {
    let exe = env::current_exe().ok()?;
    let root = exe.ancestors().find(|p| p.ends_with("target"))?.parent()?;
    root.join("Cargo.toml").is_file().then(|| root.join("out"))
}

pub fn runtime_paths(contents: &Path, fallback_id: &str) -> Vec<(&'static str, PathBuf)> {
    let plist = std::fs::read_to_string(contents.join("Info.plist")).unwrap_or_default();
    let id = plist
        .split_once("<key>CFBundleIdentifier</key>")
        .and_then(|(_, tail)| tail.trim_start().strip_prefix("<string>"))
        .and_then(|s| s.split_once("</string>"))
        .map(|(id, _)| id)
        .filter(|id| {
            id.contains('.')
                && *id != ".."
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
        })
        .unwrap_or(fallback_id);
    let get = |key| {
        env::var_os(key)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    let base = get("HOME")
        .filter(|p| p.is_absolute())
        .map(|p| p.join("Library/Application Support"))
        .unwrap_or_else(env::temp_dir)
        .join("PortFactory/Containers")
        .join(id);
    let resources = contents.join("Resources");
    let mut paths = Vec::new();
    for (primary, alias, name) in [
        ("TRANSLATOR_HOME", "AW2_DRIVE_C", "drive_c"),
        ("PORT_AOT_DIR", "AW2_DLL_AOT_DIR", "AotCache"),
        ("PORT_SHADER_CACHE", "AW2_SHADER_CACHE", "ShaderCache"),
    ] {
        let path = get(primary)
            .or_else(|| get(alias))
            .unwrap_or_else(|| base.join(name));
        paths.push((primary, path.clone()));
        paths.push((alias, path));
    }
    for (key, name) in [
        ("PORT_AOT_FALLBACK_DIR", "AotCache"),
        ("PORT_SHADER_CACHE_FALLBACK", "ShaderCache"),
        ("PORT_SHADER_MANIFEST_FALLBACK", "ShaderCache/manifest"),
        ("PORT_PSO_MANIFEST_FALLBACK", "ShaderCache/pso/pso_manifest"),
    ] {
        paths.push((key, get(key).unwrap_or_else(|| resources.join(name))));
    }
    paths
}
