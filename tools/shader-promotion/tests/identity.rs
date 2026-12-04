//! Exercise the executable on temporary inputs. No measurements or selections.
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
            format!("{key} cs {producer}\n")
        );
        fs::remove_dir_all(dir.join("decode")).unwrap();
        fs::write(&file, b"corrupt").unwrap();
        assert!(!run().status.success());
        assert_eq!(fs::read(&file).unwrap(), b"corrupt");
    }
}
