use crate::{
    cli::isolated_command,
    group::Group,
    input::Input,
    report::{Blocker, Category, Check, Key, Phase, Report},
    validate::{check_linked, verify_device_keys, DeviceVariant},
};
use dxil_metal::{
    dxbc::{build_container, sign_container},
    hash::hash128,
    pso_manifest::{
        blob_path, encode_framed_payload, encode_recipe, PortableBlendDesc, PsoRecipe,
        RECORDS_FILE, RECORD_VERSION,
    },
    CompileOptions, CompileRequest, Error, RootSignature, RootSignatureDesc, ShaderPipeline,
    ShaderProducer, ShaderStage,
};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

mod advanced;
mod opengl;
mod parallel;
mod ray;
mod sm13;

fn inspect(input: Input, requested: Phase, mixed: Result<Option<String>, String>) -> Report {
    crate::requests::inspect(input, requested, mixed, Default::default(), 1).unwrap()
}

struct Capture(PathBuf);

impl Capture {
    fn new() -> Self {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "native-coverage-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    fn put(&self, data: &[u8]) -> u128 {
        let key = hash128(data);
        let file = blob_path(&self.0, key);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, data).unwrap();
        key
    }
    // Some project-owned fixtures are unsigned. Seal them when authoring a
    // synthetic capture. The reader never edits captured bytes.
    fn signed(&self, data: &[u8]) -> u128 {
        let mut shader = data.to_vec();
        sign_container(&mut shader).unwrap();
        self.put(&shader)
    }
    fn write(&self, frames: &[Vec<u8>]) {
        fs::write(self.0.join(RECORDS_FILE), frames.concat()).unwrap();
    }
    fn report(&self) -> Report {
        inspect(Input::load(&self.0).unwrap(), Phase::Translate, Ok(None))
    }
    fn compute(&self, pin_tg: bool) -> PsoRecipe {
        PsoRecipe::Compute {
            rs_hash: self.put(&RootSignatureDesc::covering(&[]).to_rts0()),
            cs_hash: self.put(&empty_compute()),
            pin_tg,
            immut_opt: false,
        }
    }
    fn render(&self, with_icb: bool, depth_only: bool) -> PsoRecipe {
        let mut blend = PortableBlendDesc::default();
        blend.render_target[0].render_target_write_mask = 15;
        let (vs_hash, ps_hash) = if depth_only {
            (
                self.signed(include_bytes!(
                    "../../../dxil-metal/tests/fixtures/entry_v2.vs.dxil"
                )),
                None,
            )
        } else {
            (
                self.signed(include_bytes!("../../tests/fixtures/rov.vs.dxil")),
                Some(self.signed(include_bytes!("../../tests/fixtures/rov_plain.ps.dxil"))),
            )
        };
        PsoRecipe::Graphics {
            rs_hash: self.put(&RootSignatureDesc::covering(&[]).to_rts0()),
            vs_hash,
            ps_hash,
            blend,
            sample_mask: u32::MAX,
            input_layout: vec![],
            strip_cut: 0,
            topology_type: 3,
            rtv_formats: if depth_only { vec![] } else { vec![28] },
            dsv_format: 40,
            sample_count: 1,
            lazy_icb: true,
            with_icb,
            immut_opt: false,
            pso_opt_v2: false,
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(super) fn empty_compute() -> Vec<u8> {
    // Authored cs_5_0 token stream with a 4 x 8 x 1 group and ret.
    let bytes: Vec<_> = [0x50050u32, 7, 0x0400009b, 4, 8, 1, 0x0100003e]
        .into_iter()
        .flat_map(u32::to_le_bytes)
        .collect();
    build_container(&[(*b"SHEX", &bytes)])
}

fn frame(r: &PsoRecipe) -> Vec<u8> {
    encode_framed_payload(&encode_recipe(r))
}

fn noted_compute(c: &Capture) -> PsoRecipe {
    use dxil_metal::{
        DescriptorRange, DescriptorRangeType as Class, RootParameter, RootParameterKind,
        RootSignatureVersion,
    };
    let ranges = [Class::Srv, Class::Uav]
        .into_iter()
        .enumerate()
        .map(|(i, range_type)| DescriptorRange {
            range_type,
            num_descriptors: 1,
            base_shader_register: 0,
            register_space: 0,
            flags: 0,
            offset_in_descriptors_from_table_start: i as u32,
        })
        .collect();
    let root = RootSignatureDesc {
        version: RootSignatureVersion::V1_1,
        flags: 0,
        parameters: vec![RootParameter {
            kind: RootParameterKind::DescriptorTable(ranges),
            visibility: 0,
        }],
        static_samplers: vec![],
    };
    PsoRecipe::Compute {
        rs_hash: c.put(&root.to_rts0()),
        cs_hash: c.signed(include_bytes!(
            "../../../dxil-metal/src/native_dxil/fixtures/guard_open_flags.dxil"
        )),
        pin_tg: false,
        immut_opt: false,
    }
}

#[test]
fn source_notes_are_counted_per_recipe_and_can_fail_a_complete_scan() {
    let c = Capture::new();
    let r = noted_compute(&c);
    c.write(&[frame(&r), frame(&r), frame(&c.compute(false))]);
    let mut previous = None;
    for deny in [false, true] {
        let mut args = vec![
            "--json".into(),
            "--require-all".into(),
            c.0.clone().into_os_string(),
        ];
        if deny {
            args.push("--deny-source-notes".into());
        }
        let mut bytes = Vec::new();
        let status = crate::cli::run_with(args, &mut bytes).unwrap();
        assert_eq!(status, if deny { 4 } else { 0 });
        let report: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(report["coverage_complete"], true);
        let counts = &report["summary"]["totals"];
        assert_eq!(counts["translated"], 2);
        assert_eq!(counts["recipes_with_notes"], 1);
        assert_eq!(counts["translated_with_notes"], 1);
        assert_eq!(counts["source_notes_by_kind"]["undef_phi"], 1);
        let note = report["recipes"]
            .as_array()
            .unwrap()
            .iter()
            .find_map(|r| r["stages"][0]["source_notes"].get(0))
            .unwrap();
        assert_eq!(note["kind"], "undef_phi");
        assert_eq!(note["ty"], "float");
        assert_eq!(note["bits"], 0);
        if let Some(old) = &previous {
            assert_eq!(old, &bytes);
        }
        previous = Some(bytes);
    }
}

#[test]
fn offline_cli_checks_the_reported_target_even_for_compute() {
    use std::{ffi::OsString, os::unix::ffi::OsStringExt, process::Command};

    // Isolate the compiler environment from other tests. No tool discovery,
    // device, or inherited compiler selection is needed for these scans.
    let Some(case) = std::env::var_os("PORT_COVERAGE_SETUP_CHILD") else {
        for (case, target) in [
            ("valid", OsString::from("ios-26.0")),
            ("invalid", "unknown-platform".into()),
            ("encoding", OsString::from_vec(vec![0xff])),
        ] {
            let result = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "tests::offline_cli_checks_the_reported_target_even_for_compute",
                ])
                .env("PORT_COVERAGE_SETUP_CHILD", case)
                .env("PORT_SHADER_TARGET", target)
                .env("PORT_SHADER_BACKEND", "cache-only")
                .env("PATH", "/nonexistent")
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
            assert!(String::from_utf8_lossy(&result.stdout).contains("1 passed"));
        }
        return;
    };
    let c = Capture::new();
    let recipe = c.compute(false);
    c.write(&[frame(&recipe)]);
    let valid = case == "valid";
    let mut json = vec![];
    let code = crate::cli::run_with(
        vec!["--json".into(), c.0.join(RECORDS_FILE).into_os_string()],
        &mut json,
    )
    .unwrap();
    assert_eq!(code, if valid { 0 } else { 4 });
    let report: serde_json::Value = serde_json::from_slice(&json).unwrap();
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["inventory_complete"], true);
    assert_eq!(report["coverage_complete"], valid);
    assert_eq!(report["setup_errors"].as_array().unwrap().is_empty(), valid);
    assert_eq!(
        report["target"],
        std::env::var_os("PORT_SHADER_TARGET")
            .unwrap()
            .to_string_lossy()
            .as_ref()
    );
    let row = &report["recipes"][0];
    assert_eq!(
        row["policy_key"],
        Key(hash128(&encode_recipe(&recipe))).to_string()
    );
    assert_eq!(row["translation"], "passed");
    for phase in ["metallib", "linked_pso", "dispatch"] {
        assert_eq!(row[phase], "not_run");
    }
    for mode in ["--metallib", "--pso", "--mixed-fingerprint"] {
        for jobs in [&[][..], &["--jobs", "2"]] {
            let mut args = vec![mode.into(), c.0.clone().into_os_string()];
            args.extend(jobs.iter().map(OsString::from));
            let err = crate::cli::run_with(args, std::io::sink()).unwrap_err();
            assert!(err.contains("cache-only"));
        }
    }
}

fn graphics(lazy_icb: bool, with_icb: bool) -> PsoRecipe {
    PsoRecipe::Graphics {
        rs_hash: 1,
        vs_hash: 2,
        ps_hash: Some(3),
        blend: PortableBlendDesc::default(),
        sample_mask: 1,
        input_layout: vec![],
        strip_cut: 0,
        topology_type: 3,
        rtv_formats: vec![42],
        dsv_format: 0,
        sample_count: 2,
        lazy_icb,
        with_icb,
        immut_opt: false,
        pso_opt_v2: false,
    }
}

#[test]
fn translation_follows_dispatch_admission_even_when_msl_is_available() {
    let c = Capture::new();
    let mut dxil =
        include_bytes!("../../../dxil-metal/src/native_dxil/fixtures/texture_atomic.dxil").to_vec();
    sign_container(&mut dxil).unwrap();
    let root = RootSignatureDesc::covering_dxil(&dxil).unwrap();
    c.write(&[frame(&PsoRecipe::Compute {
        rs_hash: c.put(&root.to_rts0()),
        cs_hash: c.put(&dxil),
        pin_tg: false,
        immut_opt: false,
    })]);
    let rs = RootSignature::new_deferred(root);
    let opts = CompileOptions::default();
    let req = CompileRequest::new(&dxil, Some(&rs), &opts).stage(ShaderStage::Compute);
    assert!(dxil_metal::translate_native(&req).is_ok());
    let report = c.report();
    let row = &report.recipes[0];
    // Follow the production gate when live texture validation becomes available.
    match dxil_metal::native::translate_for_dispatch(&req) {
        Ok(_) => assert_eq!(row.translation, Check::Passed),
        Err(Error::Unsupported(msg)) => {
            assert_eq!(row.translation, Check::Failed);
            let b = row.blocker.as_ref().unwrap();
            assert_eq!(b.category, Category::Unsupported);
            assert!(b.detail.contains(&msg));
        }
        Err(e) => panic!("unexpected dispatch result {e}"),
    }
    assert_eq!(row.dispatch, Check::NotRun);
}

#[test]
fn repeatable_request_groups_and_separate_policy_decisions() {
    let c = Capture::new();
    let a = c.compute(false);
    c.write(&[frame(&a), frame(&c.compute(true)), frame(&a)]);
    let r = c.report();
    assert_eq!(r.exit_code(true), 0);
    assert!(r.inventory_complete && r.coverage_complete);
    assert_eq!((r.summary.frames, r.summary.verified_blobs), (3, 2));
    assert_eq!(
        (
            r.summary.distinct_policy_keys,
            r.summary.distinct_groups,
            r.summary.distinct_requests
        ),
        (2, 1, 1)
    );
    let rs = RootSignature::new_deferred(RootSignatureDesc::covering(&[]));
    let opts = CompileOptions::default();
    let expected = CompileRequest::new(&empty_compute(), Some(&rs), &opts)
        .stage(ShaderStage::Compute)
        .cache_key("");
    for row in &r.recipes {
        assert_eq!(row.policy_key, Some(row.portable_recipe_key));
        assert_eq!(row.group_recipes, 2);
        assert_eq!(row.stages[0].profile.as_deref(), Some("cs_5_0"));
        assert_eq!(row.stages[0].request_key, Some(Key(expected)));
        assert_eq!(row.stages[0].producer, Some("native-dxbc"));
        assert_eq!(row.translation, Check::Passed);
        assert_eq!(
            (row.metallib, row.linked_pso, row.dispatch),
            (Check::NotRun, Check::NotRun, Check::NotRun)
        );
    }
    let json = serde_json::to_value(&r).unwrap();
    assert_eq!(
        json["recipes"][0]["portable_recipe_key"]
            .as_str()
            .unwrap()
            .len(),
        32
    );
    assert_eq!(json, serde_json::to_value(c.report()).unwrap());
}

#[test]
fn exact_record_survives_projection_even_when_the_primary_variant_is_absent() {
    let c = Capture::new();
    for lazy in [true, false] {
        let variant = |icb| {
            let mut recipe = c.render(icb, false);
            let PsoRecipe::Graphics { lazy_icb, .. } = &mut recipe else {
                unreachable!()
            };
            *lazy_icb = lazy;
            recipe
        };
        let recorded = variant(lazy);
        let primary = Key(hash128(&encode_recipe(&variant(!lazy))));
        let exact = Key(hash128(&encode_recipe(&recorded)));
        assert_ne!(primary, exact);
        c.write(&[frame(&recorded)]);
        let report = c.report();
        assert_eq!(report.exit_code(true), 0);
        let row = &report.recipes[0];
        assert_eq!(row.portable_recipe_key, exact);
        assert_eq!(row.renderer_recipe_key, Some(primary));
        assert_eq!(row.policy_key, Some(primary));
    }
}

#[test]
fn graphics_uses_real_pixel_options() {
    let c = Capture::new();
    let mut r = c.render(false, false);
    let PsoRecipe::Graphics {
        rtv_formats,
        sample_count,
        sample_mask,
        ..
    } = &mut r
    else {
        unreachable!()
    };
    *rtv_formats = vec![42];
    *sample_count = 2;
    *sample_mask = 1;
    c.write(&[frame(&r)]);
    let input = Input::load(&c.0).unwrap();
    let d = Group::new(&r, &input.blobs).unwrap();
    let rs = RootSignature::new_deferred(RootSignatureDesc::covering(&[]));
    assert_eq!(
        d.options(&rs, ShaderStage::Vertex).unwrap(),
        CompileOptions::default()
    );
    let ps = d.options(&rs, ShaderStage::Fragment).unwrap();
    assert_eq!((ps.int_rt_mask, ps.sample_mask), (1, Some(1)));
}

#[test]
fn shared_stages_still_require_per_recipe_graphics_preflight() {
    let c = Capture::new();
    let valid = c.render(false, false);
    let mut invalid = valid.clone();
    let PsoRecipe::Graphics { dsv_format, .. } = &mut invalid else {
        unreachable!()
    };
    *dsv_format = u32::MAX;
    c.write(&[frame(&valid), frame(&invalid)]);
    let r = c.report();
    r.print();
    assert_eq!(r.summary.distinct_groups, 1);
    assert_eq!(r.summary.distinct_policy_keys, 2);
    assert_eq!(r.summary.totals.translated, 1);
    assert_eq!(r.summary.totals.invalid, 1);
    assert_eq!(r.summary.first_blockers[0].phase, Phase::Preflight);
    assert!(r
        .recipes
        .iter()
        .flat_map(|v| &v.stages)
        .all(|s| s.msl_hash.is_some()));
}

#[test]
fn unknown_frames_are_addressable_and_do_not_hide_later_recipes() {
    let c = Capture::new();
    let opaque = [RECORD_VERSION, 254, 4, 5];
    let frame_bytes = encode_framed_payload(&opaque);
    let first = frame(&c.compute(true));
    c.write(&[
        first.clone(),
        frame_bytes.clone(),
        encode_framed_payload(&[255, 1]),
        frame(&c.compute(false)),
        frame_bytes.clone(),
    ]);
    let r = c.report();
    assert_eq!(r.exit_code(false), 4);
    assert!(!r.inventory_complete && !r.coverage_complete);
    assert_eq!(
        (
            r.summary.frames,
            r.recipes.len(),
            r.summary.totals.translated
        ),
        (5, 4, 2)
    );
    let unknown = r
        .recipes
        .iter()
        .find(|v| v.portable_recipe_key == Key(hash128(&opaque)))
        .unwrap();
    assert_eq!(
        (unknown.wire.kind, unknown.wire.occurrences),
        (Some(254), 2)
    );
    assert_eq!(
        (unknown.wire.offset, unknown.wire.framed_bytes),
        (first.len(), frame_bytes.len())
    );
    assert_eq!(
        unknown.blocker.as_ref().unwrap().category,
        Category::Unsupported
    );
    assert!(unknown.policy_key.is_none() && unknown.stages.is_empty());
}

#[test]
fn empty_torn_corrupt_and_malformed_frames_never_pass() {
    let c = Capture::new();
    let good = frame(&c.compute(false));
    c.write(&[]);
    assert_eq!(c.report().exit_code(false), 4);
    let mut corrupt = good.clone();
    *corrupt.last_mut().unwrap() ^= 1;
    for tail in [
        vec![1],
        good[..8].to_vec(),
        good[..good.len() - 1].to_vec(),
        corrupt,
    ] {
        c.write(&[good.clone(), tail]);
        let r = c.report();
        assert_eq!(r.exit_code(false), 4);
        assert!(r.frame_error.is_some() && !r.inventory_complete);
        assert_eq!(r.summary.frames, 1);
    }
    c.write(&[encode_framed_payload(&[RECORD_VERSION, 1]), good]);
    let r = c.report();
    assert_eq!(r.exit_code(false), 4);
    assert_eq!(
        (r.summary.totals.invalid, r.summary.totals.translated),
        (1, 1)
    );
}

#[test]
fn validates_every_blob_even_after_an_earlier_blocker() {
    let c = Capture::new();
    let mut r = graphics(true, false);
    let mut vs = include_bytes!("../../../dxil-metal/tests/fixtures/entry_v2.vs.dxil").to_vec();
    sign_container(&mut vs).unwrap();
    let mut ps = include_bytes!("../../tests/fixtures/tess_color.ps.dxil").to_vec();
    sign_container(&mut ps).unwrap();
    let ps_key = c.put(&ps);
    if let PsoRecipe::Graphics {
        rs_hash,
        vs_hash,
        ps_hash,
        ..
    } = &mut r
    {
        *rs_hash = c.put(&RootSignatureDesc::covering(&[]).to_rts0());
        *vs_hash = c.put(&vs);
        *ps_hash = Some(ps_key);
    }
    c.write(&[frame(&r)]);
    let report = c.report();
    assert!(report.inventory_complete);
    assert_eq!(report.recipes[0].stages.len(), 2);
    assert!(report.recipes[0]
        .stages
        .iter()
        .all(|s| s.profile.is_some() && s.request_key.is_some()));
    let file = blob_path(&c.0, ps_key);
    fs::write(&file, &vs).unwrap();
    let corrupt = c.report();
    assert_eq!(corrupt.exit_code(false), 4);
    assert!(corrupt.blob_errors[&Key(ps_key)].contains("hash mismatch"));
    assert_eq!(corrupt.summary.totals.translated, 0);
    fs::remove_file(&file).unwrap();
    assert_eq!(c.report().exit_code(false), 4);
    let elsewhere = c.0.join("elsewhere");
    fs::write(&elsewhere, &ps).unwrap();
    std::os::unix::fs::symlink(elsewhere, &file).unwrap();
    assert_eq!(c.report().exit_code(false), 4);
}

#[test]
fn compiler_setup_failure_retains_translation_without_library_credit() {
    // The renderer and shader pipeline cache configuration process-wide.
    // Force discovery to fail deterministically without depending on Xcode.
    if std::env::var_os("PORT_COVERAGE_SETUP_CHILD").is_none() {
        let status = isolated_command(&std::env::current_exe().unwrap())
            .env("PORT_COVERAGE_SETUP_CHILD", "1")
            .env("PORT_SHADER_TARGET", "unknown")
            .args([
                "--exact",
                "tests::compiler_setup_failure_retains_translation_without_library_credit",
                "--test-threads=1",
            ])
            .status()
            .unwrap();
        assert!(status.success());
        return;
    }
    let c = Capture::new();
    c.write(&[frame(&c.compute(false))]);
    let r = inspect(Input::load(&c.0).unwrap(), Phase::Metallib, Ok(None));
    assert_eq!(r.exit_code(false), 4);
    assert!(r.inventory_complete && !r.coverage_complete && !r.setup_errors.is_empty());
    assert_eq!(r.summary.compile_attempts, 0);
    let row = &r.recipes[0];
    assert_eq!(row.translation, Check::Passed);
    assert_eq!(row.metallib, Check::NotRun);
    assert_eq!(row.linked_pso, Check::NotRun);
    assert_eq!(row.blocker.as_ref().unwrap().category, Category::Error);
    assert!(row.stages[0].artifact_key.is_none());
}

#[test]
fn unsupported_mesh_fragment_state_blocks_the_complete_group() {
    let c = Capture::new();
    let mut recipe = advanced::mesh(&c, false);
    let PsoRecipe::Mesh {
        sample_mask,
        sample_count,
        ..
    } = &mut recipe
    else {
        unreachable!()
    };
    *sample_count = 2;
    *sample_mask = 1;
    c.write(&[frame(&recipe)]);
    let r = c.report();
    let row = &r.recipes[0];
    assert!(r.inventory_complete && !r.coverage_complete);
    assert_eq!((r.exit_code(false), r.exit_code(true)), (0, 4));
    assert!(row.policy_key.is_none() && row.group_key.is_some());
    assert!(row.stages[0].profile.as_deref().unwrap().starts_with("ms_"));
    assert_eq!(
        row.blocker.as_ref().unwrap().category,
        Category::Unsupported
    );
    assert_eq!(row.blocker.as_ref().unwrap().phase, Phase::Preflight);
    assert_eq!(r.summary.first_blockers[0].distinct_shaders, 2);
    assert_eq!(r.summary.totals.translated, 0);
}

#[test]
fn missing_icb_archive_and_unproven_memory_hits_do_not_count() {
    let c = Capture::new();
    c.write(&[frame(&c.compute(false))]);
    // Exercise lifecycle accounting independently of the hardware test.
    for (extra, expected) in [
        (None, Check::Failed),
        (Some("archive_hit"), Check::Failed),
        (Some("memory_hit"), Check::Failed),
        (Some("compiled"), Check::Passed),
    ] {
        let mut r = c.report();
        let row = &mut r.recipes[0];
        row.linked_pso = Check::Passed;
        row.required_icb_states = vec![false, true];
        let portable_recipe_key = row.policy_key.unwrap();
        r.device_variants.push(DeviceVariant {
            portable_recipe_key,
            device_key: Key(1),
            icb: false,
            outcome: "compiled",
            evidence: "renderer_lifecycle",
        });
        if let Some(outcome) = extra {
            r.device_variants.push(DeviceVariant {
                portable_recipe_key,
                device_key: Key(2),
                icb: true,
                outcome,
                evidence: "renderer_lifecycle",
            });
        }
        verify_device_keys(&mut r);
        let row = &r.recipes[0];
        assert_eq!(row.linked_pso, expected);
        assert_eq!(row.blocker.is_none(), expected == Check::Passed);
    }
}

#[test]
fn mismatched_stage_or_container_checksum_is_invalid() {
    let c = Capture::new();
    let mut a = empty_compute();
    a[4] ^= 1;
    let mut b = empty_compute();
    let at = b.windows(4).position(|v| v == b"SHEX").unwrap() + 8;
    b[at + 2] = 1; // vs_5_0
    sign_container(&mut b).unwrap();
    for bytes in [a, b] {
        let mut r = c.compute(false);
        if let PsoRecipe::Compute { cs_hash, .. } = &mut r {
            *cs_hash = c.put(&bytes);
        }
        c.write(&[frame(&r)]);
        let report = c.report();
        assert_eq!(report.exit_code(false), 4);
        assert_eq!(report.summary.totals.invalid, 1);
        assert!(report.recipes[0].stages[0].msl_hash.is_none());
    }
}

#[test]
fn groups_locations_without_losing_diagnostic_or_changing_error_type() {
    let msg = "unsupported native DXIL: block 7 instruction 11: dx.op.foo opcode 7: detail";
    let b = Blocker::compiler(Phase::Translate, Error::Unsupported(msg.into()));
    assert_eq!(b.category, Category::Unsupported);
    assert_eq!(b.reason, "dx.op.foo opcode 7: detail");
    assert!(b.detail.contains("instruction 11"));
    for location in ["%948 from block 40", "%139 from block 0"] {
        let detail = format!("possibly live undef for phi {location}");
        let b = Blocker::compiler(Phase::Translate, Error::Unsupported(detail));
        assert_eq!(b.reason, "possibly live undef for phi");
        assert!(b.detail.contains(location));
    }
    let detail = "block 7 may return incomplete SV_TARGET1 (mask 0x3)";
    assert_eq!(
        Blocker::compiler(Phase::Translate, Error::Unsupported(detail.into())).reason,
        "may return incomplete SV_TARGET1 (mask 0x3)"
    );
    assert_eq!(
        Blocker::compiler(Phase::Translate, Error::InvalidInput(msg.into())).category,
        Category::Invalid
    );
    assert_eq!(
        Blocker::compiler(Phase::Metallib, Error::Metal(msg.into())).category,
        Category::Error
    );
    for prefix in ["mesh render pipeline", "render pipeline"] {
        let detail = format!("{prefix}: metal: render pipeline: wrong output width");
        let b = crate::validate::link_error(&detail);
        assert_eq!(b.reason, "render pipeline: wrong output width");
        assert_eq!(b.detail, detail);
    }
}

#[test]
fn focused_validation_takes_only_full_record_keys_and_requires_success() {
    let parse = crate::cli::recipe_key;
    for bad in [
        "",
        "1234",
        "A",
        "xyz",
        "+0000000000000000000000000000001",
        "0000000000000000000000000000000A",
    ] {
        assert!(parse(bad).is_err());
    }
    let c = Capture::new();
    c.write(&[frame(&c.compute(false))]);
    let mut r = c.report();
    let key = r.recipes[0].portable_recipe_key;
    assert_eq!(parse(&key.to_string()).unwrap(), key);
    r.recipes[0].blocker = Some(Blocker::new(
        Category::Unsupported,
        Phase::Translate,
        "unsupported",
    ));
    assert_eq!(r.exit_code(false), 0);
    r.build_recipes.insert(key);
    assert_eq!(r.exit_code(false), 4);
}

pub(super) fn isolated_build_test(name: &str, target: Option<&str>) -> bool {
    if std::env::var_os("PORT_COVERAGE_TEST_CHILD").is_none() {
        let mut child = isolated_command(&std::env::current_exe().unwrap());
        if let Some(target) = target {
            child.env("PORT_SHADER_TARGET", target);
        } else {
            child.env_remove("PORT_SHADER_TARGET");
        }
        let status = child
            .env("PORT_COVERAGE_TEST_CHILD", "1")
            .env("MTL_DEBUG_LAYER", "1")
            .args([
                "--ignored",
                "--exact",
                name,
                "--test-threads=1",
                "--nocapture",
            ])
            .status()
            .unwrap();
        assert!(status.success());
        return false;
    }
    true
}

#[test]
#[ignore = "requires Xcode Metal tools and the iOS SDK"]
fn portable_cross_build_does_not_claim_device_execution() {
    if !isolated_build_test(
        "tests::portable_cross_build_does_not_claim_device_execution",
        Some("ios-26.0"),
    ) {
        return;
    }
    let c = Capture::new();
    let mut records = vec![
        frame(&c.compute(false)),
        frame(&c.render(false, false)),
        frame(&sm13::pair(&c)),
    ];
    records.extend(opengl::recipes(&c).iter().map(frame));
    c.write(&records);
    let r = inspect(Input::load(&c.0).unwrap(), Phase::Metallib, Ok(None));
    r.print();
    assert_eq!(r.exit_code(true), 0);
    assert_eq!(r.target, "ios-26.0");
    assert!(r.device.is_none() && r.device_variants.is_empty());
    assert_eq!(r.summary.totals.metallibs, records.len());
    for row in &r.recipes {
        assert_eq!(row.linked_pso, Check::NotRun);
        assert_eq!(row.dispatch, Check::NotRun);
        assert!(row
            .stages
            .iter()
            .all(|s| s.artifact_key.is_some() && s.metallib_hash.is_some()));
    }
}

#[test]
#[ignore = "requires Xcode Metal tools and a physical Metal 4 GPU"]
fn focused_link_never_credits_an_unselected_variant() {
    if !isolated_build_test(
        "tests::focused_link_never_credits_an_unselected_variant",
        None,
    ) {
        return;
    }
    let c = Capture::new();
    let icb = c.render(true, false);
    let key = Key(hash128(&encode_recipe(&icb)));
    c.write(&[
        frame(&icb),
        frame(&c.render(false, false)),
        frame(&c.compute(false)),
    ]);
    let r = crate::requests::inspect(
        Input::load(&c.0).unwrap(),
        Phase::Link,
        Ok(None),
        [key].into_iter().collect(),
        1,
    )
    .unwrap();
    assert_eq!(r.exit_code(false), 0);
    assert_eq!(r.exit_code(true), 4);
    assert!(r.inventory_complete && !r.coverage_complete);
    assert_eq!(r.summary.totals.translated, 3);
    assert_eq!(r.summary.totals.metallibs, 1);
    assert_eq!(r.summary.totals.linked_psos, 1);
    assert_eq!(r.summary.compile_attempts, 2);
    assert_eq!(
        serde_json::to_value(&r).unwrap()["build_recipes"],
        serde_json::json!([key])
    );
    for row in &r.recipes {
        if row.portable_recipe_key == key {
            assert_eq!(row.device_keys.len(), 2);
        } else {
            // Linking the requested ICB variant also required the base PSO.
            // Only the requested record earned evidence as a complete group.
            assert!(row.device_keys.is_empty());
            assert!(row.stages.iter().all(|s| s.artifact_key.is_none()));
            assert_eq!(row.metallib, Check::NotRun);
            assert_eq!(row.linked_pso, Check::NotRun);
        }
    }
}

#[test]
#[ignore = "requires Xcode Metal tools and a Metal 4 GPU with raster order support"]
fn ordered_graphics_keeps_primitive_order_proof() {
    if !isolated_build_test("tests::ordered_graphics_keeps_primitive_order_proof", None) {
        return;
    }
    let c = Capture::new();
    let vs = include_bytes!("../../tests/fixtures/ordered.vs.dxil");
    let ps = include_bytes!("../../tests/fixtures/ordered_Late.ps.dxil");
    let root = RootSignatureDesc::covering_dxil(ps).unwrap();
    let recipe = PsoRecipe::Graphics {
        rs_hash: c.put(&root.to_rts0()),
        vs_hash: c.signed(vs),
        ps_hash: Some(c.signed(ps)),
        blend: PortableBlendDesc::default(),
        sample_mask: !0,
        input_layout: vec![],
        strip_cut: 0,
        topology_type: 3,
        rtv_formats: vec![],
        dsv_format: 40,
        sample_count: 1,
        lazy_icb: false,
        with_icb: false,
        immut_opt: false,
        pso_opt_v2: false,
    };
    c.write(&[frame(&recipe)]);
    let r = inspect(Input::load(&c.0).unwrap(), Phase::Link, Ok(None));
    r.print();
    assert_eq!(r.exit_code(true), 0);
    assert_eq!(r.summary.totals.metallibs, 1);
    assert_eq!(r.summary.totals.linked_psos, 1);
    assert_eq!(r.summary.totals.dispatched, 0);
}

#[test]
#[ignore = "requires Xcode Metal tools and a physical Metal 4 GPU"]
fn strict_native_device_link() {
    if !isolated_build_test("tests::strict_native_device_link", None) {
        return;
    }
    let c = Capture::new();
    let mut dxil =
        include_bytes!("../../../dxil-metal/tests/fixtures/static_samplers.cs.dxil").to_vec();
    sign_container(&mut dxil).unwrap();
    let root = RootSignatureDesc::covering_dxil(&dxil).unwrap();
    let dxil_recipe = PsoRecipe::Compute {
        rs_hash: c.put(&root.to_rts0()),
        cs_hash: c.put(&dxil),
        pin_tg: false,
        immut_opt: false,
    };
    let mut records = vec![
        frame(&dxil_recipe),
        frame(&c.compute(false)),
        frame(&c.compute(true)),
        frame(&c.render(false, false)),
        frame(&c.render(true, false)),
        frame(&c.render(false, true)),
    ];
    records.extend(advanced::recipes(&c).iter().map(frame));
    records.push(frame(&ray::linked(&c)));
    records.push(frame(&sm13::pair(&c)));
    records.extend(opengl::recipes(&c).iter().map(frame));
    c.write(&records);
    let r = inspect(Input::load(&c.0).unwrap(), Phase::Link, Ok(None));
    r.print();
    assert_eq!(r.exit_code(true), 0);
    assert_eq!(
        (
            r.summary.totals.metallibs,
            r.summary.totals.linked_psos,
            r.summary.totals.dispatched
        ),
        (records.len(), records.len(), 0)
    );
    let required: usize = r
        .recipes
        .iter()
        .map(|row| row.required_icb_states.len())
        .sum();
    assert_eq!(r.device_variants.len(), required);
    assert_eq!(
        r.device_variants
            .iter()
            .filter(|v| v.evidence == "opengl_program_and_device_build_counter")
            .count(),
        2
    );
    assert_eq!(
        r.summary.compile_attempts,
        r.summary.distinct_requests as u64
    );
    assert_eq!(r.summary.distinct_policy_keys, 5);
    let lazy = r
        .recipes
        .iter()
        .find(|row| row.policy_key.is_some() && row.device_keys.len() == 2)
        .unwrap();
    let primary = r
        .recipes
        .iter()
        .find(|row| Some(row.portable_recipe_key) == lazy.policy_key)
        .unwrap();
    assert_ne!(primary.portable_recipe_key, lazy.portable_recipe_key);
    assert_eq!(primary.device_keys, lazy.device_keys[..1]);
    assert_ne!(lazy.device_keys[0], lazy.device_keys[1]);
    let pipeline = ShaderPipeline::global().unwrap();
    assert_eq!(pipeline.stats().compiles, r.summary.compile_attempts);
    assert_eq!(pipeline.stats().disk_hits, 0);
    assert!(!dxil_metal::converter_available());
    sm13::verify_device_pair(&c, &r, pipeline);
    opengl::verify_device_programs(&c, pipeline, &r);
    let rs = RootSignature::new_deferred(root);
    let shader = pipeline
        .compile_stage(
            ShaderStage::Compute,
            &dxil,
            Some(&rs),
            &CompileOptions::default(),
        )
        .unwrap();
    let stages = &r
        .recipes
        .iter()
        .find(|v| v.portable_recipe_key == Key(hash128(&encode_recipe(&dxil_recipe))))
        .unwrap()
        .stages;
    check_linked(stages, [shader.as_ref()]).unwrap();
    assert!(check_linked(stages, []).is_err());
    let mut wrong = (*shader).clone();
    wrong.producer = ShaderProducer::Msc;
    assert!(check_linked(stages, [&wrong]).is_err());
    let mut wrong = (*shader).clone();
    wrong.stage = ShaderStage::Vertex;
    wrong.reflection.stage = ShaderStage::Vertex;
    assert!(check_linked(stages, [&wrong]).is_err());
}

#[test]
fn source_reuse_requires_a_bounded_build() {
    for args in [
        vec!["--msl-cache-mib", "8"],
        vec!["--metallib", "--stage-index", "file", "pin"],
        vec!["--metallib", "--msl-cache-mib", "0"],
        vec!["--pso", "--msl-cache-mib", "1025"],
        vec!["--metallib", "--msl-cache-mib", "2", "--msl-cache-mib", "2"],
    ] {
        let error = crate::cli::run_with(
            args.into_iter()
                .chain(["dir"])
                .map(std::ffi::OsString::from)
                .collect(),
            std::io::sink(),
        )
        .unwrap_err();
        assert!(error.contains("--msl-cache-mib"), "{error}");
    }
}
