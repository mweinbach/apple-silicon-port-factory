//! Project-authored DXIL and profiler-shaped timings exercise the production
//! recipe codec and join in the ordinary library suite. No Metal device is needed.

#[path = "fixtures.rs"]
mod fixtures;
use crate::{
    bundle_common::TempDirGuard,
    frame_report::{join_frame_recipes, parse_breakdown_json},
    json_output::{parse_json, JsonValue as J},
};
use dxil_metal::{
    dxbc,
    hash::hash128,
    pso_manifest::{encode_framed_payload, encode_recipe, PsoRecipe, RECORDS_FILE},
};
use fixtures::*;
use std::fs;

impl Fixture {
    fn report(&self, gpu: &str, frames: &str, frame: Option<u64>) -> J {
        let doc = parse_breakdown_json(&breakdown(gpu, frames), "fixture").unwrap();
        join_frame_recipes(&doc, self.dir.path(), "scene", frame, None).unwrap()
    }
}

#[test]
fn command_buffer_measurements_are_identified_as_diagnostics() {
    let f = Fixture::new();
    for (mode, warn) in [
        ("encoder_boundary", false),
        ("per_operation_split", false),
        ("compute_command_buffer_boundary", true),
        ("per_operation_split_compute_command_buffer_boundary", true),
    ] {
        let j = f.report(&format!(r#"{{"timing_resolution":"{mode}"}}"#), "", None);
        assert_eq!(at(&j, "timing_resolution").as_str(), Some(mode));
        let notes = at(&j, "notes").as_array().unwrap();
        assert_eq!(
            notes.iter().any(|note| note.as_str().unwrap().contains("Empty grids")),
            warn
        );
    }
}

fn rollup(id: u64, key: &str, solo: f64, mixed: f64) -> String {
    format!(
        r#"{{"contrib_id":{id},"key":{key},"exclusive_dur_ms":{solo},"exclusive_excl_ms":{solo},
        "mixed_encoder_dur_ms":{mixed},"mixed_encoder_excl_ms":{mixed},"total_dispatches_per_frame":3,
        "exclusive_dispatches_per_frame":1}}"#
    )
}

#[test]
fn full_keys_recover_original_blobs_and_screen_declarations_without_claiming_support() {
    let f = Fixture::new();
    let a = group(&c(1, &key(&f.a.to_uppercase(), 10, 101), 4), 4, 9., 0.1);
    let b = group(&c(2, &key(&f.b, 11, 102), 1), 1, 1., 0.8);
    let j = f.report(&format!(r#"{{"top_shaders":[{a},{b}]}}"#), "", None);
    check(&j, "manifest.records", "3");
    check(&j, "manifest.unique_recipes", "2");
    check(&j, "manifest.verified_blobs", "3");
    check(&j, "manifest.unmatched_keys", "[]");
    check(&j, "matched_rows", "2");
    check(&j, "capture_row_ids", "[1,0]"); // adjusted time takes priority over overlapping duration
    let r = at(&j, "rows.0");
    check(r, "match_status", r#""matched""#);
    assert_eq!(at(r, "portable_recipe_key").as_str().unwrap(), f.a);
    assert_eq!(at(r, "original.stage_hashes.cs").as_str().unwrap(), format!("{:032x}", hash128(SAMPLERS)));
    assert_eq!(at(r, "original.root_signature_hash").as_str().unwrap(), format!("{:032x}", f.root));
    check(r, "stage_producers.cs", r#""native-dxil""#);
    check(r, "compiled_stages.cs", r#""11111111111111111111111111111111""#);
    check(r, "original.compute.entry_point", r#""main""#);
    check(r, "original.root_signature.permits_resource_heap_indexing", "true");
    check(r, "original.eligibility", r#""metadata_candidate""#);
    check(r, "original.unsupported_features", "[]");
    check(r, "variant.threadgroup", "[16,1,1]");
    check(r, "dispatches_per_frame", "2.0");
    check(r, "exclusive_dur_ms", "9.0");
    check(r, "mixed_encoder_dur_ms", "0.0");
    check(&j, "rows.1.original.eligibility", r#""excluded""#);
    assert!(at(&j, "rows.1.original.unsupported_features").to_json_compact().contains("SFI0.Doubles"));
}

#[test]
fn mixed_time_is_counted_once_and_window_rollups_replace_overlapping_subsets() {
    let f = Fixture::new();
    let ka = key(&f.a, 10, 101);
    let a = c(1, &ka, 3);
    let b = c(2, &key(&f.b, 11, 102), 2);
    let mixed = group(&format!("{a},{b}"), 5, 2., 1.5);
    let solo = group(&a, 3, 0.1, 0.1);
    let rollup = rollup(1, &ka, 0.4, 2.5);
    let gp = format!(
        r#"{{"by_kind":[{{"dur_ms":4.1}}],"mixed_encoder_dur_ms":2.5,
        "top_shaders":[{mixed},{solo}],"by_contributor":[{rollup}],"top_passes":[{mixed}]}}"#
    );
    let frames = format!("{},{}", frame(7, &format!("{b},{a}"), 5), frame(8, &c(1, "null", 1), 1));
    let j = f.report(&gp, &frames, None);
    check(&j, "capture_row_ids", "[0]");
    check(&j, "pilot_row_ids", "[0]");
    check(&j, "isolate_group_ids", "[0]");
    check(&j, "groups.0.sole_recipe_key", "null");
    check(&j, "groups.0.example.frame", "7");
    check(&j, "groups.0.contributors.1.dispatches_per_frame", "1.0");
    check(&j, "listed_group_totals.mixed_encoder_dur_ms", "2.0");
    check(&j, "listed_group_totals.mixed_encoder_excl_ms", "1.5");
    check(&j, "listed_group_totals.exclusive_dur_ms", "0.1");
    assert!((at(&j, "unlisted_group_dur_ms").as_f64().unwrap() - 2.).abs() < 1e-8);
    check(&j, "reported_mixed_encoder_dur_ms", "2.5");
    check(&j, "rows.0.timing_source", r#""by_contributor""#);
    check(&j, "rows.0.exclusive_dur_ms", "0.4");
    check(&j, "rows.0.mixed_encoder_dur_ms", "2.5");
    check(&j, "rows.0.dispatches_per_frame", "3.0");
    check(&j, "rows.0.example.frame", "8");
    check(&j, "rows.0.example.enc_ord", "9");
    check(&j, "rows.1.timing_source", r#""top_shaders_subset""#);
    check(&j, "rows.1.exclusive_dur_ms", "0.0");
    check(&j, "rows.1.mixed_encoder_dur_ms", "2.0");
    let single = f.report(&gp, &frames, Some(8));
    check(&single, "matched_rows", "1");
    check(&single, "rows.0.exclusive_dur_ms", "1.3");
    check(&single, "rows.0.exclusive_excl_ms", "0.8");
    check(&single, "rows.0.dispatches_per_frame", "1.0");
    check(&single, "rows.0.mixed_encoder_dur_ms", "0.0");
    check(&single, "reported_mixed_encoder_dur_ms", "null");
    let absent = f.report(&gp, &frames, Some(9));
    check(&absent, "rows", "[]");
    check(&absent, "listed_group_totals.exclusive_dur_ms", "null");
    check(&absent, "capture_row_ids", "[]");
}

#[test]
fn partial_rollups_count_only_uncovered_work_and_never_sum_overlapping_bounds() {
    let f = Fixture::new();
    let first = key(&f.a, 10, 101);
    let second = key(&f.a, 10, 102);
    let shared = group(&format!("{},{}", c(1, &first, 2), c(2, &second, 4)), 6, 2., 1.);
    let extra = group(&c(2, &second, 2), 2, 1., 0.8);
    let one = rollup(1, &first, 0.5, 2.);
    let two = rollup(2, &second, 1., 2.);
    let report = |rollups: &str| {
        f.report(&format!(r#"{{"top_shaders":[{shared},{extra}],"by_contributor":[{rollups}]}}"#), "", None)
    };
    let partial = report(&one);
    check(&partial, "rows.0.timing_source", r#""partial_window""#);
    check(&partial, "rows.0.exclusive_dur_ms", "1.5");
    check(&partial, "rows.0.mixed_encoder_dur_ms", "2.0");
    check(&partial, "rows.0.dispatches_per_frame", "6.0");
    let both = report(&format!("{one},{two}"));
    check(&both, "rows.0.timing_source", r#""by_contributor""#);
    check(&both, "rows.0.exclusive_dur_ms", "1.5");
    check(&both, "rows.0.mixed_encoder_dur_ms", "null");
    check(&both, "listed_group_totals.mixed_encoder_dur_ms", "2.0");
}

#[test]
fn timeline_only_samples_and_position_buckets_identify_work_without_filling_window_gaps() {
    let f = Fixture::new();
    let sample = c(1, &key(&f.a, 1, 1), 1);
    let other = group(&c(2, &key(&f.b, 2, 2), 1), 1, 99., 99.);
    let j = f.report(&format!(r#"{{"top_passes":[{other}]}}"#), &frame(5, &sample, 1), None);
    check(&j, "matched_rows", "2");
    check(&j, "groups", "[]");
    check(&j, "rows.0.exclusive_dur_ms", "null");
    check(&j, "rows.1.dispatches_per_frame", "null");
    check(&j, "capture_row_ids", "[]");
    check(&j, "example_row_ids", "[1]");
    check(&j, "pilot_row_ids", "[]");
    let no_gpu = f.report("null", "", None);
    check(&no_gpu, "rows", "[]");
    check(&no_gpu, "manifest.matched_recipes", "0");
    assert_eq!(at(&no_gpu, "manifest.unmatched_keys").as_array().unwrap().len(), 2);
}

#[test]
fn lifecycle_definitions_resolve_referenced_ids_without_charging_builds_or_inventing_execution() {
    let f = Fixture::new();
    let a = key(&f.a, 10, 101);
    let b = key(&f.b, 11, 102);
    let raw = format!(
        r#"{{"window":{{}},"present_pacing":{{}},
        "pipeline_lifecycle":{{"events":[
            {{"contrib_id":7,"contributor":{a},"total_us":80000}},
            {{"contrib_id":8,"contributor":{b},"total_us":90000}}]}},
        "correlated_frames":[{}]}}"#,
        frame(10, &c(7, "null", 1), 1)
    );
    let doc = parse_breakdown_json(&raw, "fixture").unwrap();
    let j = join_frame_recipes(&doc, f.dir.path(), "route", Some(10), None).unwrap();
    check(&j, "matched_rows", "1");
    check(&j, "rows.0.contributor_ids", "[7]");
    check(&j, "rows.0.exclusive_dur_ms", "1.3");
    assert_eq!(at(&j, "manifest.unmatched_keys.0").as_str().unwrap(), f.b);
}

#[test]
fn external_selection_uses_only_original_compute_hashes_and_cannot_promote_an_exclusion() {
    let f = Fixture::new();
    let a = c(1, &key(&f.a, 10, 101), 1);
    let b = c(2, &key(&f.b, 11, 102), 1);
    let gpu = format!(r#"{{"top_shaders":[{},{}]}}"#, group(&a, 1, 1., 1.), group(&b, 1, 2., 2.));
    let frames = format!("{},{}", frame(1, &a, 1), frame(2, &b, 1));
    let doc = parse_breakdown_json(&breakdown(&gpu, &frames), "fixture").unwrap();
    let join = |hashes: &[u128]| {
        let set = hashes.iter().copied().collect();
        join_frame_recipes(&doc, f.dir.path(), "route", None, Some(&set)).unwrap()
    };
    let j =
        join(&[hash128(FP64), u128::from_str_radix(&f.a, 16).unwrap(), 0x11111111111111111111111111111111]);
    check(&j, "rows.0.cs_shortlisted", "false");
    check(&j, "rows.1.cs_shortlisted", "true");
    check(&j, "capture_row_ids", "[1,0]");
    check(&j, "pilot_row_ids", "[]");
    check(&join(&[]), "pilot_row_ids", "[]");
    let included = join(&[hash128(SAMPLERS)]);
    check(&included, "pilot_row_ids", "[0]");
    assert_eq!(at(&j, "listed_group_totals"), at(&included, "listed_group_totals"));
}

#[test]
fn mixed_unknowns_and_missing_devices_are_visible_and_cannot_be_pilot_examples() {
    let f = Fixture::new();
    let anonymous = format!(r#"{{"portable_recipe_key":"{}","pso_kind":"compute"}}"#, f.a);
    let a = c(1, &anonymous, 1);
    let b = c(2, &anonymous, 1);
    let synthetic = c(3, r#"{"pso_kind":"synthetic","tag":"internal_copy"}"#, 1);
    let single = group(&a, 1, 1., 1.);
    let mixed = group(&format!("{b},{synthetic}"), 2, 5., 4.);
    let j = f.report(&format!(r#"{{"top_shaders":[{single},{mixed}]}}"#), &frame(5, &a, 1), None);
    check(&j, "matched_rows", "2");
    check(&j, "rows.0.device_key_known", "false");
    check(&j, "rows.1.mixed_encoder_dur_ms", "5.0");
    check(&j, "rows.2.reason", r#""synthetic_operation""#);
    check(&j, "groups.1.sole_recipe_key", "null");
    check(&j, "capture_row_ids", "[0]");
    check(&j, "pilot_row_ids", "[]");
}

#[test]
fn variants_stay_distinct_but_recreated_objects_share_a_row_and_group_bound() {
    let f = Fixture::new();
    let a = c(1, &key(&f.a, 10, 101), 1);
    let again = c(2, &key(&f.a, 10, 102).replace("0123456789abcdef", "ffffffffffffffff"), 2);
    let b = c(3, &key(&f.a, 11, 103), 3);
    let both = group(&format!("{a},{again},{b}"), 6, 4., 2.);
    let solo = group(&b, 3, 1., 1.);
    let j = f.report(&format!(r#"{{"top_shaders":[{both},{solo}]}}"#), "", None);
    check(&j, "matched_rows", "2");
    check(&j, "manifest.matched_recipes", "1");
    assert_eq!(at(&j, "groups.0.sole_recipe_key").as_str().unwrap(), f.a);
    check(&j, "groups.0.attribution", r#""mixed""#);
    check(&j, "groups.0.contributors.0.contributor_ids", "[1,2]");
    check(&j, "groups.1.contributors.0.contributor_ids", "[3]");
    check(&j, "rows.0.shader_key", "null");
    check(&j, "rows.0.pso_uids", "[101,102]");
    check(&j, "rows.0.contributor_ids", "[1,2]");
    check(&j, "rows.0.dispatches_per_frame", "1.5");
    check(&j, "rows.0.mixed_encoder_dur_ms", "4.0");
    check(&j, "rows.1.mixed_encoder_dur_ms", "4.0");
    check(&j, "listed_group_totals.mixed_encoder_dur_ms", "4.0");
    check(&j, "rows.0.exclusive_dur_ms", "0.0");
    check(&j, "rows.1.exclusive_dur_ms", "1.0");
    check(&j, "capture_row_ids", "[1]");
}

#[test]
fn pilot_prefers_a_timed_locatable_dispatch_and_accepts_equivalent_hex_spellings() {
    let f = Fixture::new();
    let a = c(1, &key(&f.a, 10, 101), 1);
    let same = c(1, &key(&f.a.to_uppercase(), 10, 101), 1);
    let gp = format!(r#"{{"top_shaders":[{}]}}"#, group(&a, 1, 1., 1.));
    let missing_queue = frame(1, &a, 1).replace(r#""queue":0"#, r#""queue":null"#);
    let zero = frame(2, &a, 1).replace(r#""excl_us":800"#, r#""excl_us":0"#);
    let good = frame(3, &same, 1).replace(r#""excl_us":800"#, r#""excl_us":12"#);
    let j = f.report(&gp, &format!("{missing_queue},{zero},{good}"), None);
    check(&j, "target", "null");
    check(&j, "matched_rows", "1");
    check(&j, "rows.0.example.frame", "3");
    check(&j, "pilot_row_ids", "[0]");
}

#[test]
fn missing_operation_totals_quarantine_a_nominal_solo_rollup_and_leave_legacy_counts_unassigned() {
    let f = Fixture::new();
    let k = key(&f.a, 10, 101);
    let one = c(1, &k, 1);
    let rollup = rollup(1, &k, 3., 0.);
    let gp = format!(
        r#"{{"by_contributor":[{rollup}],"top_shaders":[
        {{"kind":"compute","dur_ms":3,"contributors":[{one}]}},
        {{"shader_key":"deadbeef","count_per_frame":2,"dispatches":5,"dur_ms":7}}]}}"#
    );
    let j = f.report(&gp, "", None);
    check(&j, "rows.0.rollup_problem", r#""incomplete_solo_encoder""#);
    check(&j, "rows.0.exclusive_dur_ms", "0.0");
    check(&j, "rows.0.mixed_encoder_dur_ms", "3.0");
    check(&j, "groups.0.sole_recipe_key", "null");
    check(&j, "groups.1.dispatches_per_frame", "10.0");
    check(&j, "rows.1.dispatches_per_frame", "null");
    check(&j, "listed_group_totals.unattributed_dur_ms", "7.0");
    check(&j, "capture_row_ids", "[]");
}

#[test]
fn rounded_group_means_use_recorded_rates_and_keep_specializations_separate() {
    let f = Fixture::new();
    let key = key(&f.a, 10, 101);
    let other = key.replace(r#""tbuf_spec_gen":2"#, r#""tbuf_spec_gen":3"#);
    let gp = format!(
        r#"{{"top_shaders":[{{"kind":"compute","mixed":true,
        "attribution":"mixed_encoder","contributor_count":2,"dispatches":2.6667,
        "count_per_frame":0.3,"dur_ms":1,"contributors":[
        {{"contrib_id":1,"key":{key},"dispatches":1.3333,"dispatches_per_frame":0.4}},
        {{"contrib_id":2,"key":{other},"dispatches":1.3333,"dispatches_per_frame":0.4}}]}}]}}"#
    );
    let j = f.report(&gp, "", None);
    check(&j, "matched_rows", "2");
    check(&j, "groups.0.reason", r#""shared_recipe""#);
    check(&j, "groups.0.dispatches_per_frame", "0.8");
    check(&j, "listed_group_totals.mixed_encoder_excl_ms", "null");
    check(&j, "isolate_group_ids", "[0]");
}

#[test]
fn absent_short_conflicting_and_partial_evidence_never_earns_exclusive_time() {
    let f = Fixture::new();
    let a = key(&f.a, 1, 1);
    let b = key(&f.b, 2, 2);
    let cases = [
        group(&c(1, "null", 1), 1, 1., 1.),
        group(&c(2, &key(&f.a[16..], 1, 1), 1), 1, 1., 1.),
        group(&c(3, &key(&"0".repeat(32), 1, 1), 1), 1, 1., 1.),
        group(&c(4, &a, 1), 1, 1., 1.),
        group(&c(4, &b, 1), 1, 1., 1.),
        group(&c(5, &a.replace("compute", "graphics"), 1), 1, 1., 1.),
        group(&c(6, &a, 1), 2, 1., 1.),
        format!(r#"{{"mixed":true,"contributor_count":2,"dur_ms":1,"contributors":[{}]}}"#, c(6, &a, 1)),
        format!(r#"{{"dur_ms":5,"shader_key":"{}","dispatches":61,"count_per_frame":1}}"#, &f.a[16..]),
    ];
    let j = f.report(&format!(r#"{{"top_shaders":[{}]}}"#, cases.join(",")), "", None);
    check(&j, "capture_row_ids", "[]");
    check(&j, "listed_group_totals.exclusive_dur_ms", "0.0");
    check(&j, "listed_group_totals.unattributed_dur_ms", "11.0");
    check(&j, "listed_group_totals.mixed_encoder_dur_ms", "2.0");
    check(&j, "ambiguous_rows", "2");
    check(&j, "rows.0.reason", r#""no_portable_recipe_key""#);
    check(&j, "rows.1.reason", r#""invalid_portable_recipe_key""#);
    check(&j, "rows.2.reason", r#""key_not_in_manifest""#);
    check(&j, "rows.3.reason", r#""conflicting_contributor_id""#);
    check(&j, "rows.4.reason", r#""pipeline_kind_conflict""#);
    check(&j, "groups.6.reason", r#""incomplete_operation_counts""#);
    check(&j, "groups.7.reason", r#""incomplete_contributor_list""#);
    check(&j, "groups.8.sole_recipe_key", "null");
}

#[test]
fn linked_stage_identity_survives_an_icb_recipe_and_never_enters_compute_rankings() {
    let f = Fixture::new();
    let vs_hash = blob(f.dir.path(), include_bytes!("../../../dxil-metal/tests/fixtures/entry_v2.vs.dxil"));
    let recipe = PsoRecipe::Graphics {
        rs_hash: f.root,
        vs_hash,
        ps_hash: None,
        blend: Default::default(),
        sample_mask: !0,
        input_layout: vec![],
        strip_cut: 0,
        topology_type: 3,
        rtv_formats: vec![],
        dsv_format: 0,
        sample_count: 1,
        lazy_icb: false,
        with_icb: true,
        immut_opt: false,
        pso_opt_v2: false,
    };
    let payload = encode_recipe(&recipe);
    fs::write(f.dir.path().join(RECORDS_FILE), encode_framed_payload(&payload)).unwrap();
    let key = format!(r#"{{"pso_kind":"graphics","portable_recipe_key":"{:032x}"}}"#, hash128(&payload));
    let gp = format!(
        r#"{{"top_shaders":[{{"kind":"draw","dur_ms":1,"draws":1,
        "contributors":[{{"key":{key},"draws":1}}]}}]}}"#
    );
    let j = f.report(&gp, "", None);
    check(&j, "rows.0.match_status", r#""matched""#);
    check(&j, "rows.0.original.kind", r#""graphics_icb""#);
    assert_eq!(at(&j, "rows.0.original.stage_hashes.vs").as_str().unwrap(), format!("{vs_hash:032x}"));
    check(&j, "rows.0.original.unsupported_features", r#"["non_compute_pipeline"]"#);
    check(&j, "capture_row_ids", "[]");
}

#[test]
fn gl_compute_keeps_source_identity_outside_the_direct3d_capture_list() {
    use dxil_metal::pso_manifest::{OpenGlRecipe, OpenGlStage};
    let f = Fixture::new();
    let source_hash = blob(f.dir.path(), b"#version 430\nlayout(local_size_x=1) in; void main() {}");
    let payload = encode_recipe(&PsoRecipe::OpenGl {
        state: Box::new(OpenGlRecipe::Compute {
            compute: OpenGlStage { source_hash, optimize: true },
        }),
    });
    fs::write(f.dir.path().join(RECORDS_FILE), encode_framed_payload(&payload)).unwrap();
    let k = format!(r#"{{"pso_kind":"opengl","portable_recipe_key":"{:032x}"}}"#, hash128(&payload));
    let gp = format!(r#"{{"top_shaders":[{}]}}"#, group(&c(1, &k, 1), 1, 1., 1.));
    let j = f.report(&gp, "", None);
    check(&j, "rows.0.match_status", r#""matched""#);
    let original = at(&j, "rows.0.original");
    assert_eq!(at(original, "stage_hashes.compute").as_str().unwrap(), format!("{source_hash:032x}"));
    check(original, "compute.format", r#""glsl""#);
    check(original, "compute_options.optimize", "true");
    check(original, "root_signature_hash", "null");
    check(original, "unsupported_features", r#"["opengl_compute"]"#);
    check(&j, "capture_row_ids", "[]");
    check(&j, "pilot_row_ids", "[]");
}

#[test]
fn unknown_metadata_remains_unknown_and_legacy_has_a_reason() {
    let f = Fixture::new();
    let legacy = dxbc::build_container(&[(dxbc::FOURCC_SHEX, &0x0005_0050u32.to_le_bytes())]);
    let mut groups = Vec::new();
    let mut records = Vec::new();
    for (id, bytes) in [(1, &legacy[..]), (2, &b"invalid"[..])] {
        let payload = encode_recipe(&PsoRecipe::Compute {
            rs_hash: f.root,
            cs_hash: blob(f.dir.path(), bytes),
            pin_tg: false,
            immut_opt: false,
        });
        records.extend(encode_framed_payload(&payload));
        groups.push(group(&c(id, &key(&format!("{:032x}", hash128(&payload)), id.into(), id), 1), 1, 1., 1.));
    }
    fs::write(f.dir.path().join(RECORDS_FILE), records).unwrap();
    let j = f.report(&format!(r#"{{"top_shaders":[{}]}}"#, groups.join(",")), "", None);
    check(&j, "rows.0.original.unsupported_features", r#"["legacy_token_stream"]"#);
    check(&j, "rows.0.original.compute.sfi0_flags", "null");
    check(&j, "rows.1.original.eligibility", r#""unknown""#);
    check(&j, "rows.1.original.compute", "null");
}
