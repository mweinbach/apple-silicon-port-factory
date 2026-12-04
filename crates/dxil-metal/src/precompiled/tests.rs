use super::*;
use crate::{
    pso_manifest::{encode_framed_payload, encode_recipe, PsoRecipe},
    wire, BackendKind, CacheConfig, CompileOptions, CompileRequest, ShaderPipeline,
    ShaderReflection, ShaderStage, StageInfo,
};
use std::{
    env,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

const NATIVE: &str = "pf2-native-abcdef0123456789abcdef0123456789";
const MIXED: &str = "pf2-mixed-abcdef0123456789abcdef0123456789";

// Only exercise the wire metadata here. No header fixture goes to Metal.
fn header(platform: Platform) -> Vec<u8> {
    let mut bytes = vec![0; 96];
    bytes[..4].copy_from_slice(b"MTLB");
    bytes[11] = match platform {
        Platform::MacOS => 0x81,
        Platform::Ios => 0x82,
        Platform::IosSimulator => 0x87,
    };
    bytes[12] = 26;
    bytes[16] = 96;
    bytes[24] = 88;
    bytes[32] = 4;
    bytes[72] = 92;
    bytes[80] = 4;
    bytes
}

fn entry(key: u128, producer: ShaderProducer, platform: Platform, legacy: bool) -> Vec<u8> {
    let stage = ShaderStage::Compute;
    let mut w = wire::Writer::default();
    // Construct the historical untyped v2 and v3 wire bodies explicitly.
    w.buf
        .extend_from_slice(if legacy { b"AW2SHC02" } else { b"AW2SHC03" });
    w.u128(key);
    if !legacy {
        w.u8(producer as u8);
    }
    w.u32(stage.to_raw()).str("main");
    wire::put_reflection(
        &mut w,
        &ShaderReflection {
            stage,
            function_name: "main".into(),
            resources: vec![],
            needs_function_constants: false,
            function_constants: vec![],
            info: StageInfo::Compute {
                threadgroup_size: [1, 1, 1],
            },
            json: String::new(),
        },
    );
    w.bytes(&header(platform));
    w.u128(hash128(&w.buf));
    w.buf
}

struct Fixture(PathBuf, Bundle);

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Fixture {
    fn new(ns: &str, platform: Platform) -> Self {
        static ID: AtomicUsize = AtomicUsize::new(0);
        let tmp = env::temp_dir().join(format!(
            "precompiled-{}-{}",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&tmp).unwrap();
        let resources = tmp.join("Sample.app/Contents/Resources");
        let root = resources.join("ShaderCache");
        fs::create_dir_all(&root).unwrap();
        fs::write(resources.join("game.toml"), "name = \"sample\"").unwrap();
        fs::write(root.join(utility_library(false)), header(platform)).unwrap();
        let f = Self(
            tmp,
            Bundle {
                root,
                namespace: ns.into(),
                gpu_family: CompileOptions::default().min_gpu_family as u32,
                moltenvk: false,
                requests: 1,
                recipes: usize::from(platform == Platform::MacOS),
            },
        );
        if platform == Platform::MacOS {
            f.recipe(b"compute");
        }
        f
    }

    fn recipe(&self, input: &[u8]) {
        let dir = self.1.root.join(RECIPES);
        let rs_hash = hash128(b"root");
        let cs_hash = hash128(input);
        write_atomic(&blob_path(&dir, rs_hash), b"root").unwrap();
        write_atomic(&blob_path(&dir, cs_hash), input).unwrap();
        let recipe = PsoRecipe::Compute {
            rs_hash,
            cs_hash,
            pin_tg: false,
            immut_opt: true,
        };
        fs::write(
            dir.join("records.p2m"),
            encode_framed_payload(&encode_recipe(&recipe)),
        )
        .unwrap();
    }

    fn shader(&self, key: u128, producer: ShaderProducer, platform: Platform) -> PathBuf {
        let hex = format!("{key:032x}");
        let file = self
            .1
            .root
            .join(&self.1.namespace)
            .join(&hex[..2])
            .join(format!("{hex}.aw2s"));
        write_atomic(&file, &entry(key, producer, platform, false)).unwrap();
        file
    }
}

#[test]
fn typed_libraries_and_removable_volume_metadata_round_trip() {
    let f = Fixture::new(NATIVE, Platform::MacOS);
    let root = &f.1.root;
    let file = f.shader(9, ShaderProducer::NativeDxbc, Platform::MacOS);
    let mut shader = decode_entry(&fs::read(&file).unwrap(), 9).unwrap();
    shader.native_bindings = Some(crate::native::NativeBindings::Dxbc(vec![]));
    let typed = crate::cache::encode_entry(&shader);
    assert_eq!(crate::cache::entry_version(&typed), Some(4));
    fs::write(&file, &typed).unwrap();
    f.1.seal().unwrap();
    let sidecar = file.with_file_name("._metadata.aw2s");
    fs::write(&sidecar, [0, 5, 0x16, 7, 0, 2, 0, 0]).unwrap();
    let profile = Bundle::verify_for(root, Platform::MacOS).unwrap();
    assert_eq!(profile.producers, BTreeMap::from([("native-dxbc", 1)]));
    fs::write(&sidecar, typed).unwrap();
    assert!(Bundle::verify(root).is_err());
    fs::remove_file(sidecar).unwrap();
    fs::remove_file(root.join(INDEX)).unwrap();
    assert!(macos_inventory_required(root).unwrap());
    assert!(Bundle::verify(root).is_err());
    shader.metallib[72..80].fill(0xff);
    fs::write(file, crate::cache::encode_entry(&shader)).unwrap();
    assert!(f.1.seal().unwrap_err().to_string().contains("section"));
}

#[test]
fn ray_inventory_covers_local_roots_and_generated_libraries() {
    use crate::pso_manifest::{ray::RayExport, RayStateRecipe};
    let f = Fixture::new(MIXED, Platform::MacOS);
    let dir = f.1.root.join(RECIPES);
    // Reuse both fixture blobs as an export and global root. The local root
    // is referenced only by the framed state and has no standalone request.
    let local = hash128(b"local");
    let state = RayStateRecipe {
        ty: 4,
        global_rs: Some(hash128(b"root")),
        export_local_rs: BTreeMap::from([("gen".into(), local)]),
        exports: BTreeMap::from([(
            "gen".into(),
            RayExport {
                target_name: "original".into(),
                kind: crate::dxbc::ProgramKind::RayGeneration,
                dxil_hash: hash128(b"compute"),
            },
        )]),
        ..Default::default()
    };
    let recipe = PsoRecipe::Raytracing {
        state: Box::new(state),
    };
    fs::write(
        dir.join("records.p2m"),
        encode_framed_payload(&encode_recipe(&recipe)),
    )
    .unwrap();
    f.shader(10, ShaderProducer::Msc, Platform::MacOS);
    let generated = f.shader(11, ShaderProducer::Msc, Platform::MacOS);
    assert!(f.1.seal().is_err());
    write_atomic(&blob_path(&dir, local), b"local").unwrap();
    f.1.seal().unwrap();
    assert_eq!(
        Bundle::verify_for(&f.1.root, Platform::MacOS)
            .unwrap()
            .producers["msc"],
        2
    );
    fs::remove_file(generated).unwrap();
    assert!(Bundle::verify(&f.1.root).is_err());
}

#[test]
fn mixed_inventory_binds_every_generated_entry_and_actual_producer() {
    let f = Fixture::new(MIXED, Platform::MacOS);
    let root = &f.1.root;
    let file = f.shader(1, ShaderProducer::Msc, Platform::MacOS);
    // A derived helper has no standalone request row.
    let helper = f.shader(2, ShaderProducer::NativeDxil, Platform::MacOS);
    f.1.seal().unwrap();
    let report = Bundle::verify_for(root, Platform::MacOS).unwrap();
    assert_eq!(
        report.producers,
        BTreeMap::from([("msc", 1), ("native-dxil", 1)])
    );
    let index = root.join(INDEX);
    let original = fs::read_to_string(&index).unwrap();
    assert!(original.starts_with(&format!("{V2}\t{MIXED}\t")));
    assert!(original.contains("\tprefer-native\tmacos\n"));
    assert!(original.contains(".aw2s\tnative-dxil\n"));

    // Even a freshly checksummed artifact with its updated inventory digest
    // must disagree with the stale producer column.
    let old = hash128(&fs::read(&file).unwrap());
    f.shader(1, ShaderProducer::NativeDxbc, Platform::MacOS);
    let new = hash128(&fs::read(&file).unwrap());
    fs::write(
        &index,
        original.replace(&format!("{old:032x}"), &format!("{new:032x}")),
    )
    .unwrap();
    assert!(Bundle::verify(root)
        .unwrap_err()
        .to_string()
        .contains("index mismatch"));
    f.1.seal().unwrap();
    assert_ne!(
        Bundle::verify_for(root, Platform::MacOS)
            .unwrap()
            .inventory_hash,
        report.inventory_hash
    );

    fs::remove_file(helper).unwrap();
    assert!(Bundle::verify(root).is_err());
    f.shader(2, ShaderProducer::NativeDxil, Platform::MacOS);
    Bundle::verify(root).unwrap();
    fs::write(root.join("unexpected.mtl4a"), b"host").unwrap();
    assert!(f.1.seal().is_err());
    fs::remove_file(root.join("unexpected.mtl4a")).unwrap();
    fs::write(root.parent().unwrap().join("game.toml"), b"stale").unwrap();
    assert!(Bundle::verify(root).is_err());
}

#[test]
fn unrecorded_is_legacy_only_and_pf2_never_matches_a_sibling() {
    for ns in [NATIVE, MIXED, "ir4-historical"] {
        let f = Fixture::new(ns, Platform::MacOS);
        let file = f.shader(12, ShaderProducer::Unrecorded, Platform::MacOS);
        assert_eq!(f.1.seal().is_ok(), ns.starts_with("ir"));
        fs::write(&file, entry(12, ShaderProducer::Msc, Platform::MacOS, true)).unwrap();
        if ns.starts_with("ir") {
            f.1.seal().unwrap();
            let v = Bundle::verify_for(&f.1.root, Platform::MacOS).unwrap();
            assert_eq!(v.producers["unrecorded"], 1);
            assert!(fs::read_to_string(f.1.root.join(INDEX))
                .unwrap()
                .starts_with(V1));
            f.shader(12, ShaderProducer::NativeDxil, Platform::MacOS);
            assert!(f.1.seal().is_err());
            continue;
        }
        assert!(f.1.seal().is_err());
        f.shader(12, ShaderProducer::Naga, Platform::MacOS);
        assert!(f.1.seal().is_err());
        f.shader(12, ShaderProducer::Msc, Platform::MacOS);
        assert_eq!(f.1.seal().is_ok(), ns == MIXED);
        f.shader(12, ShaderProducer::NativeDxil, Platform::MacOS);
        f.1.seal().unwrap();
        let index = f.1.root.join(INDEX);
        let text = fs::read_to_string(&index).unwrap();
        for bad in [
            ns.to_uppercase(),
            ns[..ns.len() - 1].to_string(),
            ns.replace("89", "80"),
        ] {
            fs::write(&index, text.replace(ns, &bad)).unwrap();
            assert!(Bundle::verify(&f.1.root).is_err());
        }
        fs::write(&index, text.replace(f.1.policy().as_str(), "msc")).unwrap();
        assert!(Bundle::verify(&f.1.root).is_err());
        fs::create_dir(f.1.root.join(ns.replace("89", "80"))).unwrap();
        assert!(f.1.seal().is_err());
    }
}

#[test]
fn recipes_without_standalone_requests_still_require_generated_libraries() {
    let mut f = Fixture::new(NATIVE, Platform::MacOS);
    f.1.requests = 0;
    assert!(f.1.seal().is_err());
    f.shader(1, ShaderProducer::NativeSm13, Platform::MacOS);
    f.1.seal().unwrap();
    let verified = Bundle::verify(&f.1.root).unwrap();
    assert_eq!((verified.requests, verified.recipes), (0, 1));
}

#[test]
fn ios_profiles_require_the_exact_platform_and_deployment() {
    for platform in [Platform::Ios, Platform::IosSimulator] {
        let f = Fixture::new(NATIVE, platform);
        let root = &f.1.root;
        let other = if platform == Platform::Ios {
            Platform::IosSimulator
        } else {
            Platform::Ios
        };
        f.shader(1, ShaderProducer::NativeDxbc, platform);
        assert!(verify_ios_if_present(root, platform).is_err(), "lost index");
        f.1.seal_for(platform, "26.0").unwrap();
        assert_eq!(
            verify_ios_if_present(root, platform)
                .unwrap()
                .unwrap()
                .minimum_os,
            "26.0"
        );
        assert!(Bundle::verify(root).is_err());
        assert!(Bundle::verify_for(root, other).is_err());
        assert!(f.1.seal_for(platform, "25.9").is_err());
        for wrong in [other, Platform::MacOS] {
            f.shader(1, ShaderProducer::NativeDxbc, wrong);
            assert!(f.1.seal_for(platform, "26.0").is_err());
        }
        f.shader(1, ShaderProducer::NativeDxbc, platform);
        fs::write(root.join(utility_library(false)), header(other)).unwrap();
        assert!(f.1.seal_for(platform, "26.0").is_err());
    }
}

#[test]
fn legacy_reflection_is_required_for_reference_and_forbidden_for_strict() {
    let input = dxbc::build_container(&[(*b"SHEX", &[0x50, 0, 5, 0, 2, 0, 0, 0])]);
    let mut dxil = include_bytes!("../../tests/fixtures/static_samplers.cs.dxil").to_vec();
    dxbc::sign_container(&mut dxil).unwrap();
    for ns in [MIXED, NATIVE] {
        let f = Fixture::new(ns, Platform::MacOS);
        fs::remove_dir_all(f.1.root.join(RECIPES)).unwrap();
        f.recipe(&input);
        f.shader(7, ShaderProducer::NativeDxbc, Platform::MacOS);
        assert_eq!(f.1.seal().is_ok(), ns == NATIVE);
        let sidecar = legacy_path(&f.1.root, &input);
        write_atomic(&sidecar, b"truncated").unwrap();
        assert!(f.1.seal().is_err());
        fs::write(&sidecar, &dxil).unwrap();
        assert_eq!(f.1.seal().is_ok(), ns == MIXED);
        fs::remove_file(&sidecar).unwrap();
        if ns == MIXED {
            assert!(Bundle::verify(&f.1.root).is_err());
        }
    }
}

#[test]
fn sealed_activation_is_cache_only_and_never_writes_to_the_input() {
    const CHILD: &str = "PORT_TEST_ACTIVATE_INVENTORY";
    let opts = CompileOptions::default();
    let req = CompileRequest::new(b"compute", None, &opts).stage(ShaderStage::Compute);
    if let Some(root) = env::var_os(CHILD) {
        let root = PathBuf::from(root);
        let home = PathBuf::from(env::var_os("HOME").unwrap());
        let ns = Bundle::verify(&root).unwrap().namespace;
        env::set_var("PORT_REQUIRED_SHADER_NAMESPACE", "wrong");
        assert!(activate_for_replay(&root, None).is_err());
        env::set_var("PORT_REQUIRED_SHADER_NAMESPACE", &ns);
        env::set_var("PORT_SHADER_COMPILER", "msc");
        assert!(activate_for_replay(&root, None).is_err());
        env::remove_var("PORT_SHADER_COMPILER");
        assert!(activate_for_replay(&root, Some(&root)).is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&root, home.join("alias")).unwrap();
            assert!(activate_for_replay(&root, Some(&home.join("alias/new"))).is_err());
        }
        activate_for_replay(&root, Some(&home)).unwrap();
        let report = Bundle::verify_for(&root, Platform::MacOS).unwrap();
        let writable = home
            .join(format!("{:032x}", report.inventory_hash))
            .join("pso");
        assert_eq!(
            PathBuf::from(env::var_os("PORT_PSO_CACHE").unwrap()),
            writable
        );
        for key in [
            "PORT_SHADER_TARGET",
            "PORT_SHADER_SELECTION",
            "PORT_SHADERD",
            "AW2_DXILCONV",
            "METAL_IRCONVERTER_DYLIB",
        ] {
            assert_eq!(env::var_os(key), None);
        }
        assert!(CacheConfig::from_env().disk_dir.is_none());
        let pipe = ShaderPipeline::global().unwrap();
        assert_eq!(pipe.backend(), BackendKind::CacheOnly);
        assert_eq!(pipe.policy(), report.bundle.policy());
        assert_eq!(pipe.converter_fingerprint(), ns);
        assert_eq!(
            pipe.compile(&req).unwrap().producer,
            ShaderProducer::NativeDxil
        );
        assert!(pipe
            .compile(&CompileRequest::new(b"absent", None, &opts))
            .is_err());
        assert_eq!(pipe.stats().compiles, 0);
        Bundle::verify(&root).unwrap();
        return;
    }
    for ns in [NATIVE, MIXED] {
        let f = Fixture::new(ns, Platform::MacOS);
        f.shader(
            req.cache_key(ns),
            ShaderProducer::NativeDxil,
            Platform::MacOS,
        );
        f.1.seal().unwrap();
        let home = f.0.join("home");
        fs::create_dir(&home).unwrap();
        let output = Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "precompiled::tests::sealed_activation_is_cache_only_and_never_writes_to_the_input",
                "--test-threads=1",
            ])
            .env_clear()
            .env(CHILD, &f.1.root)
            .env("HOME", home)
            .env("PORT_SHADER_BACKEND", "helper")
            .env("PORT_SHADERD", "missing")
            .env("PORT_SHADER_TARGET", "invalid")
            .env("PORT_SHADER_SELECTION", "gone")
            .env("METAL_IRCONVERTER_DYLIB", "absent")
            .env("AW2_DXILCONV", "absent")
            .env("MTL_DEBUG_LAYER", "1")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
