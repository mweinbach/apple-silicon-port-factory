//! Shared checks for the static ARM64 objects linked into Apple app executables.

use anyhow::{ensure, Context, Result};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

// The options in the loader's build script do not propagate via a .a archive.
#[path = "../../port-loader/src/builtin_image/apple_link.rs"]
pub(crate) mod builtin_link;

pub(crate) const PLIST_KEY: &str = "PortStaticAOTModules";

/// Use a fresh staging directory for every emission. A dependency alone cannot
/// stand in for a missing primary executable, even if the compiler exited 0.
pub(crate) fn emitted_objects(dir: &Path, primary: &Path) -> Result<Vec<PathBuf>> {
    let stem: String = primary
        .file_name()
        .and_then(|s| s.to_str())
        .context("missing primary executable name")?
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let required = format!("{stem}.aot.o");
    let mut found = false;
    let mut objects = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str().filter(|s| s.ends_with(".aot.o")) else {
            continue;
        };
        ensure!(
            entry.file_type()?.is_file() && entry.metadata()?.len() > 0,
            "invalid static AOT object {name}"
        );
        found |= name.eq_ignore_ascii_case(&required);
        objects.push(entry.path());
    }
    ensure!(found, "static AOT produced no object for {stem}");
    objects.sort();
    Ok(objects)
}

fn count_symbols(text: &str) -> Result<usize> {
    let mut descriptors = BTreeSet::new();
    let mut initializers = BTreeSet::new();
    for line in text.lines() {
        let Some(symbol) = line.split_whitespace().last() else {
            continue;
        };
        if let Some(id) = symbol.strip_prefix("_port_static_aot_desc_") {
            ensure!(
                !id.is_empty() && descriptors.insert(id),
                "duplicate or empty static AOT descriptor"
            );
        } else if let Some(id) = symbol.strip_prefix("_port_static_aot_init_") {
            ensure!(
                !id.is_empty() && initializers.insert(id),
                "duplicate or empty static AOT initializer"
            );
        }
    }
    ensure!(
        descriptors == initializers,
        "unpaired static AOT descriptors and initializers"
    );
    Ok(descriptors.len())
}

pub(crate) fn linked_modules(exe: &Path) -> Result<usize> {
    let out = Command::new("xcrun")
        .args(["nm", "-gU", "-arch", "arm64"])
        .arg(exe)
        .output()
        .context("inspecting linked ARM64 modules with nm")?;
    ensure!(
        out.status.success(),
        "nm failed for {}: {}",
        exe.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    count_symbols(&String::from_utf8_lossy(&out.stdout))
}

pub(crate) fn check_count(actual: usize, expected: usize) -> Result<()> {
    ensure!(
        expected > 0 && actual == expected,
        "expected {expected} static AOT modules, found {actual}"
    );
    Ok(())
}

pub(crate) fn mark_plist(plist: &str, count: usize) -> String {
    let tag = format!("<dict>\n    <key>{PLIST_KEY}</key>\n    <string>{count}</string>");
    plist.replacen("<dict>", &tag, 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bundle_common::TempDirGuard;

    #[test]
    fn primary_object_is_required_even_when_dependencies_link() {
        let stage = TempDirGuard::create_unique("static-aot-objects").unwrap();
        let root = stage.path();
        let exe = Path::new("Bin/Test App.EXE");
        fs::write(root.join("dep.dll.aot.o"), b"dep").unwrap();
        fs::write(root.join("unrelated.o"), b"extra").unwrap();
        assert!(emitted_objects(root, exe).is_err());
        let main = root.join("test_app.exe.aot.o");
        fs::write(&main, []).unwrap();
        assert!(emitted_objects(root, exe).is_err());
        fs::write(&main, b"exe").unwrap();
        assert_eq!(
            emitted_objects(root, exe).unwrap(),
            [root.join("dep.dll.aot.o"), main]
        );
    }

    #[test]
    fn signed_inventory_requires_matching_descriptor_and_initializer() {
        let pair = "123 S _port_static_aot_desc_a\n456 T _port_static_aot_init_a\n";
        assert_eq!(count_symbols(pair).unwrap(), 1);
        assert!(count_symbols(&pair.replace("init_a", "init_b")).is_err());
        assert!(count_symbols(&pair.repeat(2)).is_err());
        assert!(check_count(0, 0).is_err());
        assert!(check_count(1, 2).is_err());
        let plist = mark_plist("<plist><dict><dict></dict></dict></plist>", 2);
        assert_eq!(
            crate::bundle_common::extract_plist_string(&plist, PLIST_KEY).as_deref(),
            Some("2")
        );
    }
}
