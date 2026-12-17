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
        let shared_ellipse = variants
            .iter()
            .enumerate()
            .any(|(i, &(key, _))| key == "PF_SHARED_ELLIPSE" && enabled(i));
        let mut text = String::with_capacity(source.len());
        // Every enclosing condition must be active. A shared cube
        // footprint is only available in the weighted implementation.
        // A build option selects one arm. A target-dependent option
        // keeps both arms under a Metal version check for portable MSL.
        struct Branch {
            active: bool,
            seen_else: bool,
            target_check: bool,
        }
        let mut selected: Vec<Branch> = Vec::new();
        for line in source.split_inclusive('\n') {
            match line.trim() {
                "#else" => {
                    let Some(branch) = selected.last_mut() else {
                        panic!("unexpected #else in {name}");
                    };
                    assert!(!branch.seen_else, "duplicate #else in {name}");
                    branch.seen_else = true;
                    if branch.target_check {
                        text.push_str(line);
                    } else {
                        branch.active = !branch.active;
                    }
                }
                "#endif" => {
                    let branch = selected
                        .pop()
                        .unwrap_or_else(|| panic!("unexpected #endif in {name}"));
                    if branch.target_check {
                        text.push_str(line);
                    }
                }
                // Use identical axis arithmetic in both footprint filters
                // while keeping ordinary libraries byte-for-byte stable.
                "#include \"ellipse.metal\"" if selected.is_empty() => {
                    if shared_ellipse {
                        text.push_str(include_str!("src/native_dxil/texture/ellipse_call.metal"));
                    } else {
                        text.push_str(include_str!("src/native_dxil/texture/ellipse.metal"));
                    }
                }
                "#if defined(PF_CUBE_RUN6) || defined(PF_CUBE_CELLS)" if name == "cube_centers" => {
                    let active = variants.iter().enumerate().any(|(i, &(key, _))| {
                        matches!(key, "PF_CUBE_RUN6" | "PF_CUBE_CELLS") && enabled(i)
                    });
                    selected.push(Branch {
                        active,
                        seen_else: false,
                        target_check: false,
                    });
                }
                // The range-independent volume reduction never needs
                // extrema unless it shares them with the FMA guard.
                "#if !defined(PF_VOLUME_PLANES) || defined(PF_VOLUME_FMA)"
                    if name == "volume_weights" =>
                {
                    let has =
                        |key: &str| enabled(variants.iter().position(|&(k, _)| k == key).unwrap());
                    selected.push(Branch {
                        active: !has("PF_VOLUME_PLANES") || has("PF_VOLUME_FMA"),
                        seen_else: false,
                        target_check: false,
                    });
                }
                directive if directive.starts_with('#') => {
                    let flag = directive
                        .strip_prefix("#if defined(")
                        .and_then(|s| s.strip_suffix(')'));
                    let index = variants
                        .iter()
                        .position(|&(key, _)| Some(key) == flag)
                        .unwrap_or_else(|| panic!("unexpected directive in {name}: {directive}"));
                    let active = enabled(index);
                    let target_check = active
                        && matches!(flag, Some("PF_CUBE_ROW_READS" | "PF_VOLUME_OFFSETS"))
                        && selected.iter().all(|b| b.active);
                    if target_check {
                        text.push_str("#if __METAL_VERSION__ >= 410\n");
                    }
                    selected.push(Branch {
                        active,
                        seen_else: false,
                        target_check,
                    });
                }
                _ if selected.iter().all(|b| b.active) => text.push_str(line),
                _ => {}
            }
        }
        assert!(selected.is_empty(), "unterminated filter variant in {name}");
        fs::write(Path::new(&out).join(format!("{name}{suffix}.metal")), text).unwrap();
    }
}

fn main() {
    let rgb = ("PF_RGB_WORDS", "_rgb");
    filter_headers("cube", &[rgb, ("PF_CUBE_CACHE", "_cached")]);
    filter_headers("rgb", &[("PF_RGB_FOLD", "_fold")]);
    filter_headers(
        "cube_centers",
        &[
            ("PF_CUBE_WEIGHTS", "_weighted"),
            ("PF_SHARED_CUBE_TAPS", "_shared"),
            ("PF_CUBE_ROW_READS", "_rows"),
            ("PF_CUBE_UNIT", "_unit"),
            ("PF_CUBE_RUN6", "_run6"),
            ("PF_CUBE_CELLS", "_cells"),
            ("PF_CUBE_TERMS", "_terms"),
        ],
    );
    filter_headers(
        "volume_weights",
        &[
            ("PF_VOLUME_FMA", "_fma"),
            ("PF_VOLUME_INTERIOR", "_interior"),
            ("PF_VOLUME_TERMS", "_terms"),
            ("PF_VOLUME_PLANES", "_planes"),
            ("PF_VOLUME_PROJECTED", "_projected"),
            ("PF_VOLUME_UNSCALED", "_unscaled"),
        ],
    );
    filter_headers("volume_interior", &[("PF_VOLUME_OFFSETS", "_offsets")]);
    filter_headers(
        "square",
        &[("PF_SCALED_LINE", "_scaled"), ("PF_ZERO_LINE", "_zero")],
    );
    filter_headers(
        "packed",
        &[
            rgb,
            ("PF_FIXED_AXIS", "_axis"),
            ("PF_ZERO_OFFSET_AXIS", "_zero"),
        ],
    );
    let ellipse = ("PF_SHARED_ELLIPSE", "_shared");
    filter_headers(
        "lod",
        &[
            ("PF_PLANE_WORDS", "_plane"),
            ellipse,
            ("PF_LIVE_SAMPLER", "_live"),
        ],
    );
    filter_headers(
        "footprints",
        &[
            ("PF_OUTLINE_FOOTPRINTS", "_outline"),
            ("PF_COMPACT_FOOTPRINTS", "_compact"),
            ellipse,
        ],
    );
    let mut key = hash::KeyHasher::new("port-factory/native-compiler/v1");
    for name in ["Cargo.toml", "build.rs", "src"] {
        println!("cargo:rerun-if-changed={name}");
        fingerprint(Path::new(name), &mut key);
    }
    // Include every active translation feature, including dependencies
    // enabled by other passes. The compiler and the player share artifacts
    // across tool and Metal linkage options. Cargo can omit the variable
    // when no features are active.
    let enabled = std::env::var_os("CARGO_CFG_FEATURE")
        .unwrap_or_default()
        .into_string()
        .expect("Cargo feature names must be valid UTF-8");
    let passes: std::collections::BTreeSet<_> = enabled
        .split(',')
        .filter(|name| !matches!(*name, "" | "default" | "metal" | "tools"))
        .collect();
    for feature in passes {
        key.bytes(feature.as_bytes());
    }
    println!("cargo:rustc-env=PORT_SHADER_BUILD={:032x}", key.finish());
}
