//! Rebuild one static compute comparison from a portable PSO manifest.
//! Does not create pipeline state, populate playback caches or execute a dispatch.
use dxil_metal::{
    hash::hash128,
    native_dxil::{self, ComputeWaveRequirement, Passes, Translation},
    pso_manifest::{PortablePsoManifest, PsoRecipe},
    spirv_metal::{MetalTarget, MetalToolchain, MslCompileOptions},
    CompileOptions, CompileRequest, RootSignature, RootSignatureDesc, ShaderStage,
};
use std::{collections::BTreeMap, env, fs, io::Write, path::Path};

// Pin the control. Building the observer with extra compiler features must
// not silently change either arm of an existing comparison.
const CONTROL: Passes = Passes {
    simplify: true,
    prune_control_flow: true,
    common_expressions: true,
    dead_values: true,
    narrow_reads: true,
    terminal_texture_writes: true,
    ..Passes::NONE
};

// Exact list for the paired study. Each pass still requires its own
// eligibility proof. Never infer pipeline width from the optimized code.
const BASE: Passes = Passes {
    branch_regions: true,
    nested_branches: true,
    carried_exits: true,
    direct_loop_exits: true,
    shared_exit_tails: true,
    threaded_joins: true,
    private_loop_bounds: true,
    checked_wave_width: true,
    wave_predicates: true,
    predicated_scalars: true,

    checked_cbv: true,
    compute_root_rows: true,
    structured_words: true,
    record_reads: true,
    record_limits: true,
    record_tails: true,
    static_fields: true,

    bounded_fraction: true,
    bounded_saturates: true,
    compact_ftou: true,
    complement_comparisons: true,
    falling_ramps: true,
    guarded_floors: true,
    half_carry: true,
    half_widen: true,
    normal_bounds: true,
    numeric_saturate: true,
    observed_extrema: true,
    observed_halves: true,
    ordered_saturate: true,
    positive_roots: true,
    repeated_saturates: true,
    scalar_identities: true,

    level_calls: true,
    live_sampler: true,
    repeated_texels: true,
    sample_join: true,
    sample_priority: true,
    sample_runs: true,
    share_zero_lod: true,
    texture_updates: true,

    cube_centers: true,
    cube_row_reads: true,
    cube_weights: true,
    fixed_axis: true,
    plane_fma: true,
    plane_words: true,
    rgb_split: true,
    rgb_words: true,
    shared_cube_taps: true,
    volume_interior: true,
    volume_offsets: true,
    volume_planes: true,
    volume_terms: true,
    volume_weights: true,
    ..CONTROL
};

fn profile(name: &str) -> Result<(Passes, MetalTarget), String> {
    let mut target = MetalTarget::macos(27, 0);
    let passes = match name {
        "control40" | "control41" => CONTROL,
        "base40" | "base41" => BASE,
        "runs41" | "terms41" | "both41" | "fold41" => Passes {
            static_runs: name != "terms41",
            cube_terms: name != "runs41",
            rgb_fold: name == "fold41",
            ..BASE
        },
        _ => return Err(format!("unknown compute profile {name:?}")),
    };
    if name.ends_with("41") {
        target.msl = MslCompileOptions::metal41(false);
    }
    Ok((passes, target))
}

fn recipe_key(arg: &str) -> Result<u128, String> {
    if arg.len() != 32 || !arg.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("expected a full 32-digit hexadecimal recipe key".into());
    }
    u128::from_str_radix(arg, 16).map_err(|e| e.to_string())
}

fn inputs(manifest: &PortablePsoManifest, key: u128) -> Result<(Vec<u8>, Vec<u8>), String> {
    if !manifest.clean_tail {
        return Err("damaged or incomplete PSO record stream".into());
    }
    let mut entries = manifest.entries.iter().filter(|e| e.key == key);
    let entry = entries.next().ok_or("recipe absent from manifest")?;
    if entries.any(|other| other != entry) {
        return Err("conflicting recipes share a key".into());
    }
    let PsoRecipe::Compute {
        rs_hash, cs_hash, ..
    } = entry.recipe
    else {
        return Err("expected a compute recipe".into());
    };
    if entry.recipe.renderer_key() != key {
        return Err("compute recipe key did not round trip".into());
    }
    Ok((manifest.read_blob(rs_hash)?, manifest.read_blob(cs_hash)?))
}

fn translate(root: &[u8], code: &[u8], passes: Passes) -> Result<Translation, String> {
    if Passes::default() != CONTROL {
        return Err(
            "build the study without extra shader features and check the pinned control".into(),
        );
    }
    let desc = RootSignatureDesc::from_rts0(root).map_err(|e| e.to_string())?;
    let rs = RootSignature::new_deferred(desc);
    let options = CompileOptions::default();
    let req = CompileRequest::new(code, Some(&rs), &options).stage(ShaderStage::Compute);
    let candidate = native_dxil::translate_with_passes(&req, passes).map_err(|e| e.to_string())?;
    if passes != CONTROL {
        // Compare every contract field, including ones added after this study.
        let mut original = native_dxil::translate(&req).map_err(|e| e.to_string())?;
        let mut contract = candidate;
        let msl = std::mem::take(&mut contract.msl);
        let changes = std::mem::take(&mut contract.optimizations);
        original.msl.clear();
        original.optimizations.clear();
        if contract != original {
            return Err("compute translation changed the source or resource contract".into());
        }
        return Ok(Translation {
            msl,
            optimizations: changes,
            ..contract
        });
    }
    Ok(candidate)
}

fn save(path: &Path, data: &[u8]) -> Result<(), String> {
    fs::File::create_new(path)
        .and_then(|mut f| f.write_all(data))
        .map_err(|e| format!("{}: {e}", path.display()))
}

fn main() -> Result<(), String> {
    let args: Vec<_> = env::args_os().skip(1).collect();
    let [dir, recipe, name, out] = args.as_slice() else {
        return Err("usage: compute_air PSO_MANIFEST RECIPE PROFILE NEW_OUTPUT_DIRECTORY".into());
    };
    let key = recipe_key(recipe.to_str().ok_or("invalid recipe")?)?;
    let name = name.to_str().ok_or("invalid profile")?;
    let (passes, target) = profile(name)?;
    let manifest = PortablePsoManifest::load(dir)?;
    let (root, code) = inputs(&manifest, key)?;
    let wave = ComputeWaveRequirement::from_dxil(&code).map_err(|e| e.to_string())?;
    wave.check(32).map_err(|e| e.to_string())?;
    let translation = translate(&root, &code, passes)?;
    let source = &translation.msl;
    let out = Path::new(out);
    fs::create_dir(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let tool = MetalToolchain::discover(target).map_err(|e| e.to_string())?;
    let library = tool.compile(source).map_err(|e| e.to_string())?;
    save(&out.join("kernel.metal"), source.as_bytes())?;
    save(&out.join("kernel.metallib"), &library)?;

    let mut counts = BTreeMap::new();
    for change in &translation.optimizations {
        *counts.entry(change.pass).or_insert(0usize) += 1;
    }
    let mut report = format!(
        "scope offline-only\nrecipe {key:032x}\nroot {:032x}\nprogram {:032x}\n\
         profile {name}\ntarget macos-27.0 {}\nrequires_wave32 {}\n\
         toolchain {:032x}\ncompile_key {:032x}\nmsl {:032x}\nlibrary {:032x}\n",
        hash128(&root),
        hash128(&code),
        target.msl.std_version,
        wave.check(64).is_err(),
        tool.fingerprint(),
        tool.key(source),
        hash128(source.as_bytes()),
        hash128(&library)
    );
    for (pass, n) in counts {
        report.push_str(&format!("pass {pass} {n}\n"));
    }
    save(&out.join("report.txt"), report.as_bytes())?;
    print!("{report}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keep_the_control_and_change_one_factor_at_a_time() {
        assert_eq!(Passes::default(), CONTROL);
        for (a, b) in [("base40", "base41"), ("control40", "control41")] {
            let (left, t) = profile(a).unwrap();
            let (right, u) = profile(b).unwrap();
            assert_eq!(left, right);
            assert_eq!(t.msl.std_version, "metal4.0");
            assert_eq!(u.msl.std_version, "metal4.1");
        }
        let both = Passes {
            cube_terms: true,
            static_runs: true,
            ..BASE
        };
        for (label, flags) in [
            (
                "runs41",
                Passes {
                    static_runs: true,
                    ..BASE
                },
            ),
            (
                "terms41",
                Passes {
                    cube_terms: true,
                    ..BASE
                },
            ),
            ("both41", both),
            (
                "fold41",
                Passes {
                    rgb_fold: true,
                    ..both
                },
            ),
        ] {
            let (actual, target) = profile(label).unwrap();
            assert_eq!(flags, actual);
            assert_eq!(target.msl.std_version, "metal4.1");
            assert!(!target.msl.rtz_fp_conversion);
        }
        assert!(profile("fold40").is_err());
        assert!(profile("both41 ").is_err());
    }

    #[test]
    fn reject_prefixes_signs_and_non_hex_keys() {
        let key = format!("{:032x}", 25);
        assert_eq!(recipe_key(&key).unwrap(), 25);
        assert!(recipe_key(&key[1..]).is_err());
        assert!(recipe_key(&format!("+{}", &key[1..])).is_err());
        assert!(recipe_key(&"g".repeat(32)).is_err());
    }
}
