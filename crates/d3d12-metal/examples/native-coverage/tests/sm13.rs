use super::*;
use dxil_metal::{
    manifest::{ManifestEntry, ManifestKind},
    native_sm13,
    pso_manifest::{
        sm13::{StageRequest, VertexFetch},
        Sm13Recipe,
    },
};

fn tokens(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|w| w.to_le_bytes()).collect()
}

pub fn pair(c: &Capture) -> PsoRecipe {
    // vs_2_0 dcl_position v0, mov oPos, v0. ps_2_0 mov oC0, c0.
    let vs = tokens(&[
        0xfffe0200, 0x0200001f, 0x80000000, 0x900f0000, 0x02000001, 0xc00f0000, 0x90e40000, 0xffff,
    ]);
    let ps = tokens(&[0xffff0200, 0x02000001, 0x800f0800, 0xa0e40000, 0xffff]);
    PsoRecipe::Sm13 {
        state: Box::new(Sm13Recipe {
            vs: StageRequest {
                hash: c.put(&vs),
                optimize: true,
            },
            ps: StageRequest {
                hash: c.put(&ps),
                optimize: false,
            },
            attributes: vec![VertexFetch {
                register: 0,
                stream: 0,
                offset: 0,
                format: 3,
                stride: 16,
            }],
            target_format: 21,
            write_mask: 15,
            blend: None,
        }),
    }
}

#[test]
fn pair_uses_the_shared_original_token_identity_without_roots_or_standalone_records() {
    let c = Capture::new();
    let mut other = pair(&c);
    let PsoRecipe::Sm13 { state } = &mut other else {
        unreachable!()
    };
    state.ps.optimize = true;
    c.write(&[frame(&pair(&c)), frame(&other)]);
    let fp = format!("pf2-mixed-{:032x}", 3);
    let r = inspect(
        Input::load(&c.0).unwrap(),
        Phase::Translate,
        Ok(Some(fp.clone())),
    );
    r.print();
    assert_eq!(r.exit_code(true), 0);
    assert_eq!(
        (
            r.summary.distinct_requests,
            r.summary.distinct_groups,
            r.summary.verified_blobs
        ),
        (3, 2, 2)
    );
    for row in &r.recipes {
        assert_eq!(row.policy_key, None);
        assert_eq!(row.root_hash, None);
        assert_eq!(row.renderer_recipe_key, Some(row.portable_recipe_key));
        for (s, stage, profile) in [
            (&row.stages[0], ShaderStage::Vertex, "vs_2_0"),
            (&row.stages[1], ShaderStage::Fragment, "ps_2_0"),
        ] {
            assert_eq!(s.profile.as_deref(), Some(profile));
            let optimize = s.optimize.unwrap();
            let bytes = fs::read(blob_path(&c.0, s.shader_hash.0)).unwrap();
            let original =
                ManifestEntry::portable(ManifestKind::Sm13 { optimize }, s.shader_hash.0, stage)
                    .unwrap();
            assert_eq!(s.request_key, Some(Key(original.key)));
            assert_eq!(
                s.mixed_stage_key,
                Some(Key(native_sm13::artifact_key(&fp, &bytes, stage, optimize)))
            );
            assert!(s.native_stage_key.is_some() && s.artifact_key.is_none());
        }
    }
}

#[test]
fn malformed_tokens_layout_and_future_pair_versions_do_not_pass() {
    let c = Capture::new();
    let mut bad = pair(&c);
    let PsoRecipe::Sm13 { state } = &mut bad else {
        unreachable!()
    };
    state.attributes[0].register = 1;
    c.write(&[frame(&bad)]);
    let r = c.report();
    assert_eq!(r.summary.totals.invalid, 1);
    assert_eq!(
        r.recipes[0].blocker.as_ref().unwrap().phase,
        Phase::Preflight
    );
    assert_eq!(r.summary.totals.translated, 0);

    let PsoRecipe::Sm13 { state } = &mut bad else {
        unreachable!()
    };
    state.vs.hash = c.put(&tokens(&[0xfffe0200, 0x02000001]));
    c.write(&[frame(&bad)]);
    let r = c.report();
    assert_eq!(r.summary.totals.invalid, 1);
    assert!(!r.inventory_complete);
    assert_eq!(r.recipes[0].blocker.as_ref().unwrap().stage, Some("vs"));

    let mut future = encode_recipe(&pair(&c));
    future[2] = 255;
    c.write(&[encode_framed_payload(&future), frame(&pair(&c))]);
    let r = c.report();
    assert_eq!(r.summary.by_kind["sm13"].unsupported, 1);
    assert_eq!(r.summary.totals.translated, 1);
    assert_eq!(r.exit_code(false), 4);
    assert!(!r.inventory_complete);
}

#[test]
fn wrong_stage_and_corrupt_partner_keep_both_original_request_keys() {
    let c = Capture::new();
    let mut recipe = pair(&c);
    let PsoRecipe::Sm13 { state } = &mut recipe else {
        unreachable!()
    };
    let ps = state.ps.hash;
    std::mem::swap(&mut state.vs, &mut state.ps);
    c.write(&[frame(&recipe)]);
    fs::write(blob_path(&c.0, ps), b"wrong contents").unwrap();
    let r = c.report();
    assert_eq!(r.exit_code(false), 4);
    assert!(!r.inventory_complete);
    assert_eq!(r.summary.verified_blobs, 1);
    let row = &r.recipes[0];
    assert!(row.group_key.is_some());
    for s in &row.stages {
        assert!(s.request_key.is_some());
        assert_eq!(s.blocker.as_ref().unwrap().category, Category::Invalid);
    }
    assert_eq!(row.stages[1].profile.as_deref(), Some("vs_2_0"));
    assert_eq!(row.translation, Check::NotRun);
}

pub fn verify_device_pair(c: &Capture, report: &Report, pipe: &ShaderPipeline) {
    use d3d12_metal::metal::{pipeline::pso_cache, sm13::link_prepared};
    let PsoRecipe::Sm13 { mut state } = pair(c) else {
        unreachable!()
    };
    let key = Key(hash128(&state.payload()));
    let evidence = report
        .device_variants
        .iter()
        .find(|v| v.portable_recipe_key == key)
        .unwrap();
    assert_eq!(evidence.evidence, "sm13_pair_and_device_build_counter");
    let manifest = dxil_metal::pso_manifest::PortablePsoManifest::load(&c.0).unwrap();
    let [vs, ps] = state.prepare(pipe, |h| manifest.read_blob(h)).unwrap();
    let cache = pso_cache().unwrap();
    let before = cache.stats();
    assert!(link_prepared(cache, &state, &ps, &vs).is_err());
    let mut corrupt = (*ps).clone();
    corrupt.metallib[0] ^= 1;
    assert!(link_prepared(cache, &state, &vs, &corrupt).is_err());
    state.ps.optimize = !state.ps.optimize;
    assert!(link_prepared(cache, &state, &vs, &ps).is_err());
    assert_eq!(cache.stats().compiles, before.compiles);
}
