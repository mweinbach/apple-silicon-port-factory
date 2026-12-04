//! Exercise the executable on temporary inputs. No measurements or approvals.
use dxil_metal::{
    hash::hash128,
    pso_manifest::{blob_path, encode_framed_payload, encode_recipe, PsoRecipe},
};
use std::{fs, path::PathBuf, process::Command};

struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("shader-study-{label}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn reader() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_shader-study-identity"));
    command.env("PORT_SHADER_CACHE_FALLBACK", "0");
    command
}

fn save_blob(dir: &std::path::Path, bytes: &[u8]) -> u128 {
    let key = hash128(bytes);
    let file = blob_path(dir, key);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, bytes).unwrap();
    key
}

#[test]
fn inventory_requires_clean_tail_and_verified_inputs() {
    let tmp = Scratch::new("manifest");
    let dir = &tmp.0;
    let blob = b"codec test only";
    let key = hash128(blob);
    let recipe = encode_recipe(&PsoRecipe::Compute {
        rs_hash: key,
        cs_hash: key,
        pin_tg: true,
        immut_opt: false,
    });
    let mut bytes = encode_framed_payload(&recipe);
    let log = dir.join("records.p2m");
    fs::write(&log, &bytes).unwrap();
    let run = || reader().arg("inventory").arg(dir).output().unwrap();
    assert!(!run().status.success());
    let file = blob_path(dir, key);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, b"wrong").unwrap();
    assert!(!run().status.success());
    fs::write(&file, blob).unwrap();
    let out = run();
    assert!(out.status.success());
    let id = hash128(&recipe);
    assert!(String::from_utf8(out.stdout).unwrap().contains(&format!(
        "recipe {id:032x} {id:032x} compute {key:032x} cs={key:032x}"
    )));
    bytes.push(0);
    fs::write(log, bytes).unwrap();
    assert!(!run().status.success());
}

#[test]
fn mixed_ray_record_is_verified_and_excluded() {
    use dxil_metal::{
        dxbc::ProgramKind,
        pso_manifest::ray::{RayExport, RayStateRecipe},
    };

    let tmp = Scratch::new("mixed");
    let dir = &tmp.0;
    let cs = save_blob(dir, b"compute codec input");
    let compute = encode_recipe(&PsoRecipe::Compute {
        rs_hash: cs,
        cs_hash: cs,
        pin_tg: false,
        immut_opt: false,
    });
    let library = b"ray codec input";
    let mut state = RayStateRecipe {
        ty: 3,
        ..Default::default()
    };
    state.exports.insert(
        "r".into(),
        RayExport {
            target_name: "r".into(),
            kind: ProgramKind::RayGeneration,
            dxil_hash: hash128(library),
        },
    );
    let ray = encode_recipe(&PsoRecipe::Raytracing {
        state: Box::new(state),
    });
    let mut log = encode_framed_payload(&compute);
    log.extend(encode_framed_payload(&ray));
    fs::write(dir.join("records.p2m"), log).unwrap();
    let run = || reader().arg("inventory").arg(dir).output().unwrap();
    assert!(
        !run().status.success(),
        "missing ray input must fail even when excluded"
    );
    save_blob(dir, library);
    let out = run();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains(&format!("recipe {:032x} ", hash128(&compute))));
    assert!(text.contains(&format!("excluded {:032x} raytracing", hash128(&ray))));
    assert!(!text.contains(&format!("recipe {:032x} ", hash128(&ray))));
}

#[cfg(target_os = "macos")]
#[path = "identity/host.rs"]
mod host;
