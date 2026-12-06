//! Give native translations a reproducible compiler identity, including uncommitted
//! changes. Keep absolute build paths, signing timestamps and Git out of the key.
#[allow(dead_code)]
#[path = "src/hash.rs"]
mod hash;

use std::{fs, path::Path};

fn fingerprint(path: &Path, key: &mut hash::KeyHasher) {
    if path.is_dir() {
        let mut entries: Vec<_> = fs::read_dir(path)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        entries.sort();
        for file in entries {
            fingerprint(&file, key);
        }
    } else if matches!(
        path.extension().and_then(|s| s.to_str()),
        Some("rs" | "metal" | "toml")
    ) {
        key.bytes(path.to_str().unwrap().as_bytes())
            .bytes(&fs::read(path).unwrap());
    }
}

fn main() {
    let mut key = hash::KeyHasher::new("port-factory/native-compiler/v1");
    for name in ["Cargo.toml", "build.rs", "src"] {
        println!("cargo:rerun-if-changed={name}");
        fingerprint(Path::new(name), &mut key);
    }
    // Cargo features can select different lowering for identical source files.
    // Keep CLI and archive support orthogonal so tools and players can share
    // artifacts. Only features that change translation belong in this list.
    if cfg!(feature = "experimental-sample-lod") {
        key.bytes(b"experimental-sample-lod");
    }
    if cfg!(feature = "experimental-scope-guards") {
        key.bytes(b"experimental-scope-guards");
    }
    if cfg!(feature = "experimental-shared-filters") {
        key.bytes(b"experimental-shared-filters");
    }
    if cfg!(feature = "experimental-indexed-reuse") {
        key.bytes(b"experimental-indexed-reuse");
    }
    if cfg!(feature = "experimental-branch-regions") {
        key.bytes(b"experimental-branch-regions");
    }
    if cfg!(feature = "experimental-sample-runs") {
        key.bytes(b"experimental-sample-runs");
    }
    if cfg!(feature = "experimental-sample-join") {
        key.bytes(b"experimental-sample-join");
    }
    if cfg!(feature = "experimental-volume-weights") {
        key.bytes(b"experimental-volume-weights");
    }
    if cfg!(feature = "experimental-rgb-words") {
        key.bytes(b"experimental-rgb-words");
    }
    println!("cargo:rustc-env=PORT_SHADER_BUILD={:032x}", key.finish());
}
