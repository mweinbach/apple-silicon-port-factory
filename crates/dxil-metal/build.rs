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

// Even an unused default template argument can change Metal inlining. Resolve
// these small conditional sections once per build so ordinary DXBC and DXIL
// programs keep the original helper signatures, bodies and source keys.
fn filter_headers(name: &str, variants: &[(&str, &str)]) {
    let source = fs::read_to_string(format!("src/native_dxil/texture/{name}.metal")).unwrap();
    let out = std::env::var_os("OUT_DIR").unwrap();
    for mask in 0..(1usize << variants.len()) {
        let enabled = |index: usize| mask & (1usize << index) != 0;
        let mut suffix = String::new();
        for (index, (_, part)) in variants.iter().enumerate() {
            if enabled(index) {
                suffix.push_str(part);
            }
        }
        let mut text = String::with_capacity(source.len());
        let mut selected: Option<(bool, bool)> = None;
        for line in source.split_inclusive('\n') {
            match line.trim() {
                "#else" => {
                    let Some((active, false)) = selected else {
                        panic!("unexpected #else in {name}");
                    };
                    selected = Some((!active, true));
                }
                "#endif" => {
                    assert!(selected.take().is_some(), "unexpected #endif in {name}");
                }
                // Use identical axis arithmetic in both footprint filters
                // while keeping ordinary libraries byte-for-byte stable.
                "#include \"ellipse.metal\"" if selected.is_none() => {
                    text.push_str(include_str!("src/native_dxil/texture/ellipse.metal"));
                }
                directive if directive.starts_with('#') => {
                    assert_eq!(selected, None, "nested filter variant in {name}");
                    let flag = directive
                        .strip_prefix("#if defined(")
                        .and_then(|s| s.strip_suffix(')'));
                    let index = variants
                        .iter()
                        .position(|&(key, _)| Some(key) == flag)
                        .unwrap_or_else(|| panic!("unexpected directive in {name}: {directive}"));
                    selected = Some((enabled(index), false));
                }
                _ if !matches!(selected, Some((false, _))) => text.push_str(line),
                _ => {}
            }
        }
        assert!(selected.is_none(), "unterminated filter variant in {name}");
        fs::write(Path::new(&out).join(format!("{name}{suffix}.metal")), text).unwrap();
    }
}

fn main() {
    let rgb = ("PF_RGB_WORDS", "_rgb");
    filter_headers("cube", &[rgb]);
    filter_headers("packed", &[rgb, ("PF_FIXED_AXIS", "_axis")]);
    filter_headers("lod", &[("PF_PLANE_WORDS", "_plane")]);
    filter_headers("footprints", &[]);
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
    if cfg!(feature = "experimental-shared-vectors") {
        key.bytes(b"experimental-shared-vectors");
    }
    if cfg!(feature = "experimental-shared-gradients") {
        key.bytes(b"experimental-shared-gradients");
    }
    if cfg!(feature = "experimental-packed-taps") {
        key.bytes(b"experimental-packed-taps");
    }
    if cfg!(feature = "experimental-short-gradient-lines") {
        key.bytes(b"experimental-short-gradient-lines");
    }
    if cfg!(feature = "experimental-coordinate-fractions") {
        key.bytes(b"experimental-coordinate-fractions");
    }
    if cfg!(feature = "experimental-coordinate-casts") {
        key.bytes(b"experimental-coordinate-casts");
    }
    if cfg!(feature = "experimental-constant-srvs") {
        key.bytes(b"experimental-constant-srvs");
    }
    if cfg!(feature = "experimental-constant-cbv") {
        key.bytes(b"experimental-constant-cbv");
    }
    if cfg!(feature = "experimental-shared-texture-base") {
        key.bytes(b"experimental-shared-texture-base");
    }
    if cfg!(feature = "experimental-shared-sample-guards") {
        key.bytes(b"experimental-shared-sample-guards");
    }
    if cfg!(feature = "experimental-level-endpoints") {
        key.bytes(b"experimental-level-endpoints");
    }
    if cfg!(feature = "experimental-linear-mip-pairs") {
        key.bytes(b"experimental-linear-mip-pairs");
    }
    if cfg!(feature = "experimental-shared-footprints") {
        key.bytes(b"experimental-shared-footprints");
    }
    if cfg!(feature = "experimental-guarded-endpoints") {
        key.bytes(b"experimental-guarded-endpoints");
    }
    if cfg!(feature = "experimental-primary-mip") {
        key.bytes(b"experimental-primary-mip");
    }
    if cfg!(feature = "experimental-iteration-vote") {
        key.bytes(b"experimental-iteration-vote");
    }
    if cfg!(feature = "experimental-repeat-levels") {
        key.bytes(b"experimental-repeat-levels");
    }
    if cfg!(feature = "experimental-channel-vectors") {
        key.bytes(b"experimental-channel-vectors");
    }
    if cfg!(feature = "experimental-early-page-rank") {
        key.bytes(b"experimental-early-page-rank");
    }
    if cfg!(feature = "experimental-page-groups") {
        key.bytes(b"experimental-page-groups");
    }
    if cfg!(feature = "experimental-shared-pages") {
        key.bytes(b"experimental-shared-pages");
    }
    if cfg!(feature = "experimental-fragment-visibility") {
        key.bytes(b"experimental-fragment-visibility");
    }
    if cfg!(feature = "experimental-directory-loads") {
        key.bytes(b"experimental-directory-loads");
    }
    if cfg!(feature = "experimental-predicated-pages") {
        key.bytes(b"experimental-predicated-pages");
    }
    if cfg!(feature = "experimental-predicated-scalars") {
        key.bytes(b"experimental-predicated-scalars");
    }
    if cfg!(feature = "experimental-mip-extents") {
        key.bytes(b"experimental-mip-extents");
    }
    if cfg!(feature = "experimental-null-regions") {
        key.bytes(b"experimental-null-regions");
    }
    if cfg!(feature = "experimental-distinct-mips") {
        key.bytes(b"experimental-distinct-mips");
    }
    if cfg!(feature = "experimental-shared-levels") {
        key.bytes(b"experimental-shared-levels");
    }
    if cfg!(feature = "experimental-shared-filters") {
        key.bytes(b"experimental-shared-filters");
    }
    if cfg!(feature = "experimental-indexed-reuse") {
        key.bytes(b"experimental-indexed-reuse");
    }
    if cfg!(feature = "experimental-grouped-texture-loads") {
        key.bytes(b"experimental-grouped-texture-loads");
    }
    if cfg!(feature = "experimental-quad-read-loops") {
        key.bytes(b"experimental-quad-read-loops");
    }
    if cfg!(feature = "experimental-structured-fields") {
        key.bytes(b"experimental-structured-fields");
    }
    if cfg!(feature = "experimental-fragment-tail") {
        key.bytes(b"experimental-fragment-tail");
    }
    if cfg!(feature = "experimental-shared-pixel-outputs") {
        key.bytes(b"experimental-shared-pixel-outputs");
    }
    if cfg!(feature = "experimental-fragment-joins") {
        key.bytes(b"experimental-fragment-joins");
    }
    if cfg!(feature = "experimental-branch-regions") {
        key.bytes(b"experimental-branch-regions");
    }
    if cfg!(feature = "experimental-direct-phi-edges") {
        key.bytes(b"experimental-direct-phi-edges");
    }
    if cfg!(feature = "experimental-adjacent-tests") {
        key.bytes(b"experimental-adjacent-tests");
    }
    if cfg!(feature = "experimental-joined-arithmetic") {
        key.bytes(b"experimental-joined-arithmetic");
    }
    if cfg!(feature = "experimental-guarded-roots") {
        key.bytes(b"experimental-guarded-roots");
    }
    if cfg!(feature = "experimental-complement-comparisons") {
        key.bytes(b"experimental-complement-comparisons");
    }
    if cfg!(feature = "experimental-ordered-saturate") {
        key.bytes(b"experimental-ordered-saturate");
    }
    if cfg!(feature = "experimental-native-saturate") {
        key.bytes(b"experimental-native-saturate");
    }
    if cfg!(feature = "experimental-scalar-identities") {
        key.bytes(b"experimental-scalar-identities");
    }
    if cfg!(feature = "experimental-reciprocal") {
        key.bytes(b"experimental-reciprocal");
    }
    if cfg!(feature = "experimental-fused-mad") {
        key.bytes(b"experimental-fused-mad");
    }
    if cfg!(feature = "experimental-fused-products") {
        key.bytes(b"experimental-fused-products");
    }
    if cfg!(feature = "experimental-shared-zero-lod") {
        key.bytes(b"experimental-shared-zero-lod");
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
    if cfg!(feature = "experimental-half-widen") {
        key.bytes(b"experimental-half-widen");
    }
    if cfg!(feature = "experimental-fixed-axis") {
        key.bytes(b"experimental-fixed-axis");
    }
    if cfg!(feature = "experimental-plane-words") {
        key.bytes(b"experimental-plane-words");
    }
    if cfg!(feature = "experimental-rgb-words") {
        key.bytes(b"experimental-rgb-words");
    }
    println!("cargo:rustc-env=PORT_SHADER_BUILD={:032x}", key.finish());
}
