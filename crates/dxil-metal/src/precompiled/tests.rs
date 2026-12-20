use super::*;
use crate::{
    manifest::{Manifest, ManifestWriter},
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
const COMPUTE: &[u8] = include_bytes!("../../tests/fixtures/static_samplers.cs.dxil");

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
                requests: usize::from(ns.starts_with("ir")),
                recipes: usize::from(platform == Platform::MacOS),
            },
        );
        if platform == Platform::MacOS {
            f.recipe(b"compute");
        }
        f
    }

    fn standalone(&mut self, req: &CompileRequest<'_>) -> u128 {
        ManifestWriter::open(self.1.root.join("manifest"))
            .unwrap()
            .record(req)
            .unwrap();
        self.1.requests += 1;
        req.cache_key(&self.1.namespace)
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
        let mut bytes = entry(key, producer, platform, false);
        if producer == ShaderProducer::NativeDxil {
            let mut shader = decode_entry(&bytes, key).unwrap();
            shader.native_bindings = Some(crate::native::NativeBindings::Dxil(vec![]));
            bytes = crate::cache::encode_entry(&shader);
        }
        write_atomic(&file, &bytes).unwrap();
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
    // The recipe, namespace and ray configuration together select the
    // generated dispatch. A valid generic compute entry at that key fails.
    let manifest = PortablePsoManifest::load(&dir).unwrap();
    let options = CompileOptions {
        ray_tracing: Some(crate::ray::configuration(None, None)),
        ..Default::default()
    };
    let key = crate::cache::ray_dispatch_key(manifest.entries[0].key, MIXED, &options);
    let generated = f.shader(key, ShaderProducer::NativeDxil, Platform::MacOS);
    let err = f.1.seal().unwrap_err().to_string();
    assert!(err.contains("invalid native DXR linked artifact"), "{err}");
    let mut shader = decode_entry(&fs::read(&generated).unwrap(), key).unwrap();
    shader.function_name = crate::native_dxil::ray::ENTRY.into();
    shader.reflection.function_name = shader.function_name.clone();
    write_atomic(&generated, &crate::cache::encode_entry(&shader)).unwrap();
    assert!(f.1.seal().is_err());
    write_atomic(&blob_path(&dir, local), b"local").unwrap();
    f.1.seal().unwrap();
    assert_eq!(
        Bundle::verify_for(&f.1.root, Platform::MacOS)
            .unwrap()
            .producers["native-dxil"],
        1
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
    for (ns, producer) in [
        (NATIVE, ShaderProducer::NativeDxbc),
        (MIXED, ShaderProducer::Msc),
        ("ir4-historical", ShaderProducer::Msc),
    ] {
        let mut f = Fixture::new(ns, Platform::MacOS);
        f.1.requests = 0;
        assert!(f.1.seal().is_err());
        f.shader(1, producer, Platform::MacOS);
        f.1.seal().unwrap();
        let verified = Bundle::verify(&f.1.root).unwrap();
        assert_eq!((verified.requests, verified.recipes), (0, 1));
        assert_eq!(verified.standalone_manifest(), None);
    }
}

#[test]
fn standalone_requires_checked_inputs_and_the_exact_compatible_artifact() {
    let mut f = Fixture::new(MIXED, Platform::MacOS);
    let opts = CompileOptions::default();
    let key = f.standalone(&CompileRequest::new(COMPUTE, None, &opts).stage(ShaderStage::Compute));
    f.shader(11, ShaderProducer::NativeDxil, Platform::MacOS);
    assert!(f
        .1
        .seal()
        .unwrap_err()
        .to_string()
        .contains("missing standalone"));
    f.shader(key, ShaderProducer::NativeDxbc, Platform::MacOS);
    assert!(f
        .1
        .seal()
        .unwrap_err()
        .to_string()
        .contains("binding provenance"));
    f.shader(key, ShaderProducer::Msc, Platform::MacOS);
    f.1.seal().unwrap();
    let dir = f.1.standalone_manifest().unwrap();
    let rows = dir.join("records.aw2m");
    let row = fs::read(&rows).unwrap();
    let input = dir.join(Manifest::load_strict(&dir).unwrap().entries[0].input_path());
    fs::write(dir.join("unused.bin"), b"extra").unwrap();
    assert!(f.1.seal().is_err());
    fs::remove_file(dir.join("unused.bin")).unwrap();
    fs::write(&rows, row.repeat(2)).unwrap();
    f.1.requests = 2;
    assert!(f.1.seal().unwrap_err().to_string().contains("duplicate"));
    f.1.requests = 1;
    fs::write(&rows, &row[..row.len() - 1]).unwrap();
    assert!(f.1.seal().is_err());
    fs::write(&rows, row).unwrap();
    Bundle::verify(&f.1.root).unwrap();
    fs::write(&input, b"stale").unwrap();
    assert!(f.1.seal().is_err());
    fs::remove_file(input).unwrap();
    assert!(Bundle::verify(&f.1.root).is_err());
}

#[test]
fn standalone_keys_track_aliases_generated_entries_and_sealed_contents() {
    let platform = Platform::MacOS;
    let mut f = Fixture::new(MIXED, platform);
    let opts = CompileOptions::default();
    let implicit = CompileRequest::new(COMPUTE, None, &opts).stage(ShaderStage::Compute);
    let entry = Container::parse(COMPUTE)
        .unwrap()
        .entry_point()
        .unwrap_or_else(|| "main".into());
    let explicit = CompileRequest::new(COMPUTE, None, &opts)
        .entry_point(&entry)
        .stage(ShaderStage::Compute);
    let key = f.standalone(&implicit);
    assert_eq!(f.standalone(&explicit), key);
    let file = f.shader(key, ShaderProducer::Msc, platform);
    let generated = f.shader(11, ShaderProducer::NativeDxil, platform);
    f.1.seal().unwrap();

    let (v, map) = Bundle::verify_standalone_keys(&f.1.root, platform).unwrap();
    assert_eq!(
        v.inventory_hash,
        hash128(&fs::read(f.1.root.join(INDEX)).unwrap())
    );
    assert_eq!(
        map.manifest_hash,
        Some(hash128(
            &fs::read(f.1.root.join("manifest").join(crate::manifest::RECORDS)).unwrap()
        ))
    );
    assert_eq!(map.requests.len(), 2);
    assert_eq!(map.libraries.len(), 2);
    for req in [&implicit, &explicit] {
        let r = map.requests[&req.cache_key("")];
        assert_eq!(r.library_key, key);
        assert_eq!(r.input_hash, hash128(COMPUTE));
        assert_eq!(r.expected_stage, Some(ShaderStage::Compute));
    }
    let sh = map.libraries[&key];
    assert_eq!(sh.entry_hash, hash128(&fs::read(&file).unwrap()));
    assert_eq!(sh.entry_version, 3);
    assert_eq!(map.libraries[&11].entry_version, 4);
    assert_eq!(sh.metallib_hash, hash128(&header(platform)));
    assert_eq!(sh.metallib_bytes, 96);
    assert_eq!(sh.bindings_hash, None);
    assert!(map.libraries[&11].bindings_hash.is_some());
    assert_eq!(sh.producer, ShaderProducer::Msc);
    assert_eq!(map.libraries[&11].producer, ShaderProducer::NativeDxil);
    assert!(Bundle::verify_standalone_keys(&f.1.root, Platform::Ios).is_err());
    // A different valid entry still disagrees with the sealed inventory.
    let original = fs::read(&generated).unwrap();
    let mut other = decode_entry(&original, 11).unwrap();
    other.reflection.json = "changed".into();
    fs::write(&generated, crate::cache::encode_entry(&other)).unwrap();
    assert!(Bundle::verify_standalone_keys(&f.1.root, platform).is_err());
    f.1.seal().unwrap();
    let (_, next) = Bundle::verify_standalone_keys(&f.1.root, platform).unwrap();
    let before = map.libraries[&11];
    let after = next.libraries[&11];
    assert_ne!(before.reflection_hash, after.reflection_hash);
    assert_eq!(before.metallib_hash, after.metallib_hash);
    assert_eq!(before.bindings_hash, after.bindings_hash);
    fs::remove_file(file).unwrap();
    assert!(Bundle::verify_standalone_keys(&f.1.root, platform).is_err());
}

#[test]
fn standalone_keys_require_actual_requests_and_match_the_target() {
    for platform in [Platform::Ios, Platform::IosSimulator] {
        let mut f = Fixture::new(NATIVE, platform);
        let opts = CompileOptions::default();
        let key = f.standalone(&CompileRequest::new(COMPUTE, None, &opts));
        f.shader(key, ShaderProducer::NativeDxil, platform);
        f.1.seal_for(platform, "26.0").unwrap();
        let (_, map) = Bundle::verify_standalone_keys(&f.1.root, platform).unwrap();
        assert_eq!(map.requests.len(), 1);
        assert_eq!(map.requests.values().next().unwrap().expected_stage, None);
        assert!(Bundle::verify_standalone_keys(&f.1.root, Platform::MacOS).is_err());
    }
    let f = Fixture::new(NATIVE, Platform::MacOS);
    f.shader(7, ShaderProducer::NativeDxil, Platform::MacOS);
    f.1.seal().unwrap();
    assert!(Bundle::verify_standalone_keys(&f.1.root, Platform::MacOS)
        .unwrap_err()
        .to_string()
        .contains("no standalone manifest"));
}

#[test]
fn standalone_headers_check_each_alias_and_original_stage() {
    let platform = Platform::MacOS;
    let opts = CompileOptions::default();
    let mut f = Fixture::new(NATIVE, platform);
    let a = CompileRequest::new(COMPUTE, None, &opts).stage(ShaderStage::Compute);
    let name = Container::parse(COMPUTE)
        .unwrap()
        .entry_point()
        .unwrap_or_else(|| "main".into());
    let b = CompileRequest::new(COMPUTE, None, &opts)
        .entry_point(&name)
        .stage(ShaderStage::Fragment);
    let key = f.standalone(&a);
    assert_eq!(key, f.standalone(&b));
    f.shader(key, ShaderProducer::NativeDxil, platform);
    assert!(f
        .1
        .seal()
        .unwrap_err()
        .to_string()
        .contains("requested stage"));

    // No requested stage. The container still has to match the typed shader.
    for bad in [
        include_bytes!("../../tests/fixtures/entry_v2.vs.dxil").as_slice(),
        b"invalid container".as_slice(),
    ] {
        let mut f = Fixture::new(NATIVE, platform);
        for good in [COMPUTE, bad] {
            let key = f.standalone(&CompileRequest::new(good, None, &opts));
            f.shader(key, ShaderProducer::NativeDxil, platform);
        }
        assert!(f
            .1
            .seal()
            .unwrap_err()
            .to_string()
            .contains("binding provenance"));
    }
}

#[test]
fn standalone_inputs_are_bound_to_both_reads_without_reopening_per_request() {
    use crate::root_signature::{RootSignature, RootSignatureDesc, RootSignatureVersion};
    let platform = Platform::MacOS;
    let mut f = Fixture::new(NATIVE, platform);
    let root = RootSignature::new_deferred(RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        flags: 0,
        parameters: vec![],
        static_samplers: vec![],
    });
    let opts = CompileOptions::default();
    let mut entries = Vec::new();
    for rs in [None, Some(root.as_ref())] {
        let req = CompileRequest::new(COMPUTE, rs, &opts);
        let key = f.standalone(&req);
        let file = f.shader(key, ShaderProducer::NativeDxil, platform);
        entries.push(decode_entry(&fs::read(file).unwrap(), key).unwrap());
    }
    assert_ne!(entries[0].key, entries[1].key);
    f.1.seal().unwrap();
    let dir = f.1.standalone_manifest().unwrap();
    let input = dir.join(Manifest::load_strict(&dir).unwrap().entries[0].input_path());
    let files = [
        input.clone(),
        crate::manifest::rs_path(&dir, root.hash()),
        dir.join(crate::manifest::RECORDS),
    ];
    let load = || requests::Requests::load(&f.1, &mut HashSet::new(), None).unwrap();
    for file in &files {
        let mut rows = load();
        let mut changed = fs::read(file).unwrap();
        changed[0] ^= 1;
        assert!(rows
            .check_file(file, hash128(&changed))
            .unwrap_err()
            .to_string()
            .contains("changed during verification"));
    }
    let mut rows = load();
    // The per-request provenance check must use the parsed header. The
    // independent inventory walk still rejects an absent or changed file.
    fs::remove_file(&input).unwrap();
    for stage in &entries {
        rows.check(stage, false).unwrap();
    }
    for file in &files[1..] {
        assert!(rows
            .check_file(file, hash128(&fs::read(file).unwrap()))
            .unwrap());
    }
    assert!(rows
        .finish()
        .unwrap_err()
        .to_string()
        .contains("missing standalone manifest input"));
    assert!(Bundle::verify(&f.1.root).is_err());
}

#[test]
fn ios_profiles_require_the_exact_platform_and_deployment() {
    for platform in [Platform::Ios, Platform::IosSimulator] {
        let mut f = Fixture::new(NATIVE, platform);
        let key = f.standalone(&CompileRequest::new(
            COMPUTE,
            None,
            &CompileOptions::default(),
        ));
        let root = &f.1.root;
        let other = if platform == Platform::Ios {
            Platform::IosSimulator
        } else {
            Platform::Ios
        };
        f.shader(key, ShaderProducer::NativeDxil, platform);
        assert!(verify_ios_if_present(root, platform).is_err(), "lost index");
        f.1.seal_for(platform, "26.0").unwrap();
        let mut wrong_profile = f.1.clone();
        wrong_profile.gpu_family = 0;
        assert!(wrong_profile.seal_for(platform, "26.0").is_err());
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
            f.shader(key, ShaderProducer::NativeDxil, wrong);
            assert!(f.1.seal_for(platform, "26.0").is_err());
        }
        f.shader(key, ShaderProducer::NativeDxil, platform);
        fs::write(root.join(utility_library(false)), header(other)).unwrap();
        assert!(f.1.seal_for(platform, "26.0").is_err());
    }
}

#[test]
fn mobile_recipes_must_be_checkable_offline_and_have_every_stage() {
    use crate::pso_manifest::{OpenGlRecipe, OpenGlStage};
    let mut f = Fixture::new(NATIVE, Platform::Ios);
    f.1.recipes = 1;
    f.1.gpu_family = 0;
    f.recipe(b"compute");
    let error = f.1.seal_for(Platform::Ios, "26.0").unwrap_err();
    assert!(
        error
            .to_string()
            .contains("unsupported iOS pipeline recipe"),
        "{error}"
    );
    let recipe = PsoRecipe::OpenGl {
        state: Box::new(OpenGlRecipe::Compute {
            compute: OpenGlStage {
                source_hash: hash128(b"compute"),
                optimize: true,
            },
        }),
    };
    fs::write(
        f.1.root.join(RECIPES).join("records.p2m"),
        encode_framed_payload(&encode_recipe(&recipe)),
    )
    .unwrap();
    let error = f.1.seal_for(Platform::Ios, "26.0").unwrap_err();
    assert!(
        error.to_string().contains("OpenGL recipe") && error.to_string().contains(".aw2s"),
        "{error}"
    );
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
    let opts = CompileOptions::for_family(crate::GpuFamily::Apple7);
    let req = CompileRequest::new(COMPUTE, None, &opts).stage(ShaderStage::Compute);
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
        let bound = CompileOptions::default();
        assert_eq!(bound.min_gpu_family, crate::GpuFamily::Apple7);
        let req = CompileRequest::new(COMPUTE, None, &bound).stage(ShaderStage::Compute);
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
        let signed: Vec<_> = report
            .bundle
            .standalone_manifest()
            .map(|p| p.canonicalize().unwrap())
            .into_iter()
            .collect();
        assert_eq!(env::var("PORT_SHADER_MANIFEST").unwrap(), "0");
        assert_eq!(Manifest::discover_dirs(), signed);
        let private = home.join("private");
        ManifestWriter::open(&private)
            .unwrap()
            .record(&req)
            .unwrap();
        env::set_var("PORT_SHADER_MANIFEST", &private);
        env::set_var("PORT_SHADER_MANIFEST_FALLBACK", &private);
        assert!(ManifestWriter::from_env().is_none());
        assert_eq!(Manifest::discover_dirs(), signed);
        assert_eq!(Manifest::discover_fallback_dirs(), signed);
        assert_eq!(Manifest::load_strict(&private).unwrap().dir(), private);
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
        let mut f = Fixture::new(ns, Platform::MacOS);
        f.1.gpu_family = 1007;
        if ns == MIXED {
            f.standalone(&req);
        }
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

#[test]
fn forward_compatible_air_but_exact_archives() {
    assert!(super::check_family(1007, 1009, false).is_ok());
    assert!(super::check_family(1009, 1007, false).is_err());
    assert!(super::check_family(1007, 1009, true).is_err());
    assert!(super::check_family(1008, 1008, true).is_ok());
}
