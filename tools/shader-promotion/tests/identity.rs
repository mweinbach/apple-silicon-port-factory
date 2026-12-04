//! Exercise the executable on temporary inputs. No measurements or selections.
use dxil_metal::{
    hash::hash128,
    pso_manifest::{blob_path, decode_recipe, encode_framed_payload, encode_recipe, PsoRecipe},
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
fn mixed_ray_record_is_verified_and_excluded_or_refused_by_older_codecs() {
    let tmp = Scratch::new("mixed");
    let dir = &tmp.0;
    let save = |bytes: &[u8]| {
        let key = hash128(bytes);
        let file = blob_path(dir, key);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, bytes).unwrap();
        key
    };
    let cs = save(b"compute codec input");
    let compute = encode_recipe(&PsoRecipe::Compute {
        rs_hash: cs,
        cs_hash: cs,
        pin_tg: false,
        immut_opt: false,
    });
    // Fixed kind-8 v1 wire fixture so the test also builds before the DXR codec.
    // A type-3 state with one ray-generation export "r" and no hit groups.
    let library = b"ray codec input";
    let mut ray = vec![1, 8, 1, 1, 3, 0, 0, 0];
    ray.extend([0; 16]); // flags, node, absent configs and roots, empty local associations
    ray.extend([1, 0, 0, 0, 1, 0, 0, 0, b'r', 1, 0, 0, 0, b'r', 0]);
    ray.extend(hash128(library).to_le_bytes());
    ray.extend([0; 4]);
    let mut log = encode_framed_payload(&compute);
    log.extend(encode_framed_payload(&ray));
    fs::write(dir.join("records.p2m"), log).unwrap();
    let run = || reader().arg("inventory").arg(dir).output().unwrap();
    assert!(
        !run().status.success(),
        "missing ray input must fail even when excluded"
    );
    save(library);
    let out = run();
    match decode_recipe(&ray) {
        Err(e) if e == "pso manifest: unknown kind 8" => {
            assert!(!out.status.success());
            assert!(
                out.stdout.is_empty(),
                "never return just the compute prefix"
            );
            assert!(String::from_utf8_lossy(&out.stderr).contains("incomplete manifest"));
        }
        Ok(row) => {
            assert_eq!(encode_recipe(&row.recipe), ray);
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            let text = String::from_utf8(out.stdout).unwrap();
            assert!(text.contains(&format!("recipe {:032x} ", hash128(&compute))));
            assert!(text.contains(&format!("excluded {:032x} raytracing", row.key)));
            assert!(!text.contains(&format!("recipe {:032x} ", row.key)));
        }
        Err(e) => panic!("invalid ray fixture: {e}"),
    }
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires MSC and the Metal build tools on a macOS 27 build host"]
fn read_real_reference_and_native_cache_entries() {
    use dxil_metal::{
        hash::dxbc_checksum, BackendKind, CacheConfig, CompileOptions, CompileRequest,
        CompilerPolicy, RootSignatureDesc, ShaderPipeline, ShaderStage,
    };
    use std::{io::Write, process::Stdio};

    let tmp = Scratch::new("entries");
    let mut input =
        include_bytes!("../../../crates/dxil-metal/tests/fixtures/static_samplers.cs.dxil")
            .to_vec();
    let len = u32::from_le_bytes(input[24..28].try_into().unwrap()) as usize;
    let checksum = dxbc_checksum(&input[20..len]);
    input[4..20].copy_from_slice(&checksum);
    let desc = RootSignatureDesc::covering_dxil(&input).unwrap();
    for (policy, producer) in [
        (CompilerPolicy::Msc, "msc"),
        (CompilerPolicy::Native, "native-dxil"),
    ] {
        let config = CacheConfig {
            disk_dir: Some(tmp.0.join("cache")),
            memory_limit_bytes: 0,
        };
        let pipeline = ShaderPipeline::with_policy(config, BackendKind::InProcess, policy).unwrap();
        let root = pipeline.root_signature(&desc.to_blob()).unwrap();
        let opts = CompileOptions::default();
        let request = CompileRequest::new(&input, Some(&root), &opts).stage(ShaderStage::Compute);
        let shader = pipeline.compile(&request).unwrap();
        let key = format!("{:032x}", shader.key);
        let dir = tmp.0.join(producer);
        fs::create_dir(&dir).unwrap();
        let file = dir.join(format!("{key}.aw2s"));
        fs::copy(pipeline.cache().entry_path(shader.key).unwrap(), &file).unwrap();
        let run = || {
            let mut child = reader()
                .arg("entries")
                .arg(&dir)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            writeln!(child.stdin.take().unwrap(), "{key}").unwrap();
            child.wait_with_output().unwrap()
        };
        let out = run();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            String::from_utf8(out.stdout).unwrap(),
            format!("{key} cs {producer} 16,1,1\n")
        );
        fs::remove_dir_all(dir.join("decode")).unwrap();
        fs::write(&file, b"corrupt").unwrap();
        assert!(!run().status.success());
        assert_eq!(fs::read(&file).unwrap(), b"corrupt");
    }
}
