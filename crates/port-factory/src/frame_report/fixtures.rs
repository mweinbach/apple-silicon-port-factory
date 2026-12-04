//! Common inputs for the frame-report library and CLI tests. Both test modules
//! import their JSON and temporary directory helpers from port-factory.

use super::{parse_json, TempDirGuard, J};
use dxil_metal::{
    hash::hash128,
    pso_manifest::{blob_path, encode_framed_payload, encode_recipe, PsoRecipe, RECORDS_FILE},
    root_signature::flags,
    RootSignatureDesc,
};
use std::{fs, path::Path};

pub const SAMPLERS: &[u8] = include_bytes!("../../../dxil-metal/tests/fixtures/static_samplers.cs.dxil");
pub const FP64: &[u8] = include_bytes!("../../../dxil-metal/tests/fixtures/fp64_in_register.cs.dxil");

pub fn blob(dir: &Path, data: &[u8]) -> u128 {
    let h = hash128(data);
    let p = blob_path(dir, h);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, data).unwrap();
    h
}

pub struct Fixture {
    pub dir: TempDirGuard,
    pub root: u128,
    pub a: String,
    pub b: String,
}

impl Fixture {
    pub fn new() -> Self {
        let dir = TempDirGuard::create_unique("frame-recipes").unwrap();
        let mut rs = RootSignatureDesc::covering_dxil(SAMPLERS).unwrap();
        rs.flags |= flags::CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED;
        let root = blob(dir.path(), &rs.to_rts0());
        let mut records = vec![];
        let mut add = |bytes| {
            let payload = encode_recipe(&PsoRecipe::Compute {
                rs_hash: root,
                cs_hash: blob(dir.path(), bytes),
                pin_tg: true,
                immut_opt: false,
            });
            records.extend(encode_framed_payload(&payload));
            format!("{:032x}", hash128(&payload))
        };
        let a = add(SAMPLERS);
        let b = add(FP64);
        assert_eq!(a, add(SAMPLERS)); // duplicate capture is not ambiguous
        fs::write(dir.path().join(RECORDS_FILE), records).unwrap();
        Self { dir, root, a, b }
    }
}

pub fn breakdown(gpu: &str, frames: &str) -> String {
    format!(
        r#"{{"window":{{"frame_count":10}},"present_pacing":{{}},"gpu_passes":{gpu},"correlated_frames":[{frames}]}}"#
    )
}

pub fn key(recipe: &str, device: u128, uid: u64) -> String {
    // Converted stage identity deliberately differs from both original hashes.
    format!(
        r#"{{"pso_kind":"compute","pso_uid":{uid},"portable_recipe_key":"{recipe}",
        "stage_producers":{{"cs":"native-dxil"}},"shader_key":"0123456789abcdef","stages":{{"cs":"11111111111111111111111111111111"}},
        "device_key":"{device:032x}","base_device_key":"00000000000000000000000000000003",
        "variant":{{"tbuf_spec_gen":2,"threadgroup":[16,1,1]}}}}"#
    )
}

pub fn c(id: u64, key: &str, n: u64) -> String {
    format!(r#"{{"contrib_id":{id},"key":{key},"dispatches":{n}}}"#)
}

pub fn group(contributors: &str, n: u64, dur: f64, excl: f64) -> String {
    format!(
        r#"{{"kind":"compute","count_per_frame":0.5,"dispatches":{n},
        "dur_ms":{dur},"excl_ms":{excl},"contributors":[{contributors}]}}"#
    )
}

pub fn frame(n: u64, contributors: &str, dispatches: u64) -> String {
    format!(
        r#"{{"frame":{n},"gpu_submits":[{{"submit_seq":88,"list_ord":3,"queue":0,
        "encoders":[{{"kind":"compute","enc_ord":9,"dur_us":1300,"excl_us":800,
        "dispatches":{dispatches},"contributors":[{contributors}]}}]}}]}}"#
    )
}

pub fn at<'a>(mut v: &'a J, path: &str) -> &'a J {
    for p in path.split('.') {
        v = if let Ok(i) = p.parse::<usize>() {
            &v.as_array().unwrap()[i]
        } else {
            v.get(p).unwrap_or_else(|| panic!("missing {path}"))
        };
    }
    v
}

pub fn check(v: &J, path: &str, expected: &str) {
    assert_eq!(at(v, path), &parse_json(expected).unwrap(), "{path}");
}
