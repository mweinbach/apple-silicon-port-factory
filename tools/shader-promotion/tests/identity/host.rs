//! Build real cache entries in temporary directories. The only selection here
//! is a private trial on a repository fixture. There is no timing or approval.
use super::*;
use dxil_metal::{
    hash::dxbc_checksum,
    native::compiler_fingerprint,
    ray::{RayHelper, ReferenceCompiler},
    BackendKind, CacheConfig, CompileOptions, CompileRequest, CompilerPolicy, RayTracingConfig,
    RootSignatureDesc, ShaderPipeline, ShaderProducer, ShaderStage,
};
use std::{
    io::Write,
    path::Path,
    process::{Output, Stdio},
};

fn signed(source: &[u8]) -> Vec<u8> {
    let mut bytes = source.to_vec();
    let len = u32::from_le_bytes(bytes[24..28].try_into().unwrap()) as usize;
    let checksum = dxbc_checksum(&bytes[20..len]);
    bytes[4..20].copy_from_slice(&checksum);
    bytes
}

fn pipeline(tmp: &Scratch, policy: CompilerPolicy) -> ShaderPipeline {
    let config = CacheConfig {
        disk_dir: Some(tmp.0.join("cache")),
        memory_limit_bytes: 0,
    };
    ShaderPipeline::with_policy(config, BackendKind::InProcess, policy).unwrap()
}

fn copy_entry(tmp: &Scratch, pipe: &ShaderPipeline, key: u128) -> PathBuf {
    let dir = tmp.0.join(format!("{key:032x}"));
    fs::create_dir(&dir).unwrap();
    fs::copy(
        pipe.cache().entry_path(key).unwrap(),
        dir.join(format!("{key:032x}.aw2s")),
    )
    .unwrap();
    dir
}

fn decode(dir: &Path, key: u128) -> Output {
    let mut child = reader()
        .arg("entries")
        .arg(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(child.stdin.take().unwrap(), "{key:032x}").unwrap();
    child.wait_with_output().unwrap()
}

fn success(out: Output) -> String {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
#[ignore = "requires MSC, Python and Metal build tools on macOS"]
fn read_real_reference_and_selected_cache_entries() {
    let tmp = Scratch::new("entries");
    let input = signed(include_bytes!(
        "../../../../crates/dxil-metal/tests/fixtures/static_samplers.cs.dxil"
    ));
    // PSO recording hashes the raw canonical RTS0, without a DXBC wrapper.
    let root = RootSignatureDesc::covering_dxil(&input).unwrap().to_rts0();
    let rs_hash = save_blob(&tmp.0, &root);
    let cs_hash = save_blob(&tmp.0, &input);
    let payload = |pin_tg| {
        encode_recipe(&PsoRecipe::Compute {
            rs_hash,
            cs_hash,
            pin_tg,
            immut_opt: false,
        })
    };
    let recipe = |pin_tg| hash128(&payload(pin_tg));
    let mut log = encode_framed_payload(&payload(true));
    log.extend(encode_framed_payload(&payload(false)));
    fs::write(tmp.0.join("records.p2m"), log).unwrap();
    let inventory = success(reader().arg("inventory").arg(&tmp.0).output().unwrap());
    for key in [recipe(true), recipe(false)] {
        assert!(inventory.contains(&format!(
            "recipe {key:032x} {key:032x} compute {rs_hash:032x} cs={cs_hash:032x}"
        )));
    }
    let child_receipt = std::env::var_os("PORT_STUDY_TEST_CHILD");
    let (policy, producer) = if child_receipt.is_some() {
        (CompilerPolicy::PreferNative, "native-dxil")
    } else {
        (CompilerPolicy::Msc, "msc")
    };
    let pipe = pipeline(&tmp, policy);
    let rs = pipe.root_signature(&root).unwrap();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(&input, Some(&rs), &opts).stage(ShaderStage::Compute);
    let shader = pipe.compile_compute(recipe(true), &req).unwrap();
    let key = shader.key;
    let dir = copy_entry(&tmp, &pipe, key);
    assert_eq!(
        success(decode(&dir, key)),
        format!("{key:032x} cs {producer} 16,1,1\n")
    );
    fs::remove_dir_all(dir.join("decode")).unwrap();
    let file = dir.join(format!("{key:032x}.aw2s"));
    fs::write(&file, b"corrupt").unwrap();
    assert!(!decode(&dir, key).status.success());
    assert_eq!(fs::read(&file).unwrap(), b"corrupt");

    let ids = success(reader().arg("compiler").output().unwrap());
    let fields: Vec<_> = ids.split_whitespace().collect();
    if let Some(file) = child_receipt {
        assert_eq!(fields[1], pipe.converter_fingerprint());
        assert_eq!(
            pipe.compile_compute(recipe(false), &req).unwrap().producer,
            ShaderProducer::Msc
        );
        assert_eq!(pipe.compile(&req).unwrap().producer, ShaderProducer::Msc);
        fs::write(file, ids).unwrap();
        return;
    }
    assert_eq!(fields[2], pipe.converter_fingerprint());
    let compiler = compiler_fingerprint(CompilerPolicy::PreferNative).unwrap();
    assert_eq!(fields[1], compiler);
    // Exercise the same canonical bytes the Python gate would write. Give
    // the selected pipeline its own process so the parent stays unfiltered.
    let trial = tmp.0.join("test-trial");
    let bytes = success(Command::new("python3")
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args(["-c", "import proof, sys; sys.stdout.buffer.write(proof.selection(sys.argv[1], sys.argv[2:]))"])
        .arg(&compiler).arg(format!("{:032x}", recipe(true))).output().unwrap());
    fs::write(&trial, bytes).unwrap();
    let probe = || {
        reader()
            .arg("compiler")
            .env("PORT_SHADER_COMPILER", "prefer-native")
            .env("PORT_SHADER_SELECTION", &trial)
            .output()
            .unwrap()
    };
    let selected_ids = success(probe());
    assert_ne!(selected_ids.split_whitespace().nth(1).unwrap(), compiler);
    let receipt = tmp.0.join("checked-namespace");
    let status = Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "host::read_real_reference_and_selected_cache_entries",
            "--test-threads=1",
        ])
        .env("PORT_STUDY_TEST_CHILD", &receipt)
        .env("PORT_SHADER_COMPILER", "prefer-native")
        .env("PORT_SHADER_SELECTION", &trial)
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(fs::read_to_string(receipt).unwrap(), selected_ids);
    fs::write(
        &trial,
        format!("port-shader-selection-v1\ncompiler {compiler}\n"),
    )
    .unwrap();
    assert_ne!(success(probe()), selected_ids);
    fs::write(
        &trial,
        format!("port-shader-selection-v1\ncompiler pf2-mixed-{:032x}\n", 0),
    )
    .unwrap();
    let stale = probe();
    assert!(!stale.status.success());
    assert!(String::from_utf8_lossy(&stale.stderr).contains("selection targets"));
}

#[test]
#[ignore = "requires MSC on a macOS build host"]
fn refuse_actual_generated_and_fused_ray_entries() {
    use dxil_metal::{
        root_signature::flags::LOCAL_ROOT_SIGNATURE, RootDescriptor, RootDescriptorKind,
        RootParameter, RootParameterKind, RootSignatureVersion,
    };
    let tmp = Scratch::new("ray");
    let pipe = pipeline(&tmp, CompilerPolicy::Msc);
    let compiler = ReferenceCompiler::new(&pipe).unwrap();
    let options = CompileOptions {
        ray_tracing: Some(RayTracingConfig {
            max_attribute_size_in_bytes: 8,
            max_recursive_depth: 1,
            ray_generation_mode: 1,
            ..Default::default()
        }),
        ..Default::default()
    };
    let reject = |key, reason| {
        let out = decode(&copy_entry(&tmp, &pipe, key), key);
        assert!(!out.status.success());
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(error.contains(reason), "{error}");
    };
    for helper in [
        RayHelper::Dispatch,
        RayHelper::Triangle,
        RayHelper::Procedural,
    ] {
        let shader = compiler.helper(helper, &options).unwrap();
        reject(
            shader.key,
            if shader.stage == ShaderStage::Compute {
                "need reflected compute threadgroup"
            } else {
                "unsupported stage Intersection"
            },
        );
    }
    let input = signed(include_bytes!(
        "../../../../crates/d3d12-metal/tests/fixtures/procedural.lib.dxil"
    ));
    // Match the procedural fixture's global t0/u0 and local b0, space 1.
    let root = |flags, parameters| {
        pipe.root_signature(
            &RootSignatureDesc {
                version: RootSignatureVersion::V1_1,
                flags,
                parameters,
                static_samplers: vec![],
            }
            .to_blob(),
        )
        .unwrap()
    };
    let global = root(
        0,
        [RootDescriptorKind::Srv, RootDescriptorKind::Uav]
            .into_iter()
            .map(|kind| RootParameter {
                visibility: 0,
                kind: RootParameterKind::Descriptor(
                    kind,
                    RootDescriptor {
                        shader_register: 0,
                        register_space: 0,
                        flags: 0,
                    },
                ),
            })
            .collect(),
    );
    let local = root(
        LOCAL_ROOT_SIGNATURE,
        vec![RootParameter {
            visibility: 0,
            kind: RootParameterKind::Constants {
                shader_register: 0,
                register_space: 1,
                num_32bit_values: 1,
            },
        }],
    );
    let fused = compiler
        .combined(
            (&input, "Intersect"),
            (&input, "Accept"),
            Some(&global),
            Some(&local),
            &CompileOptions {
                hit_group_type: Some(1),
                metal_function_name: Some("test_fused".into()),
                ..options
            },
        )
        .unwrap();
    assert!(matches!(
        fused.stage,
        ShaderStage::AnyHit | ShaderStage::Intersection
    ));
    reject(fused.key, "unsupported stage");
}
