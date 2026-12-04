//! Generate a tiny, disposable manifest using the real record and root codecs.
use dxil_metal::{
    hash::hash128,
    pso_manifest::{blob_path, encode_framed_payload, encode_recipe, write_atomic_once, PsoRecipe},
    RootSignatureDesc, StaticSampler,
};
use std::{env, fs, path::Path};

fn blob(bytes: &[u8]) -> u128 {
    let h = hash128(bytes);
    write_atomic_once(&blob_path(Path::new("."), h), bytes).unwrap();
    h
}

fn main() {
    let shader = fs::read(env::args_os().nth(1).unwrap()).unwrap();
    let mut root = RootSignatureDesc::covering_dxil(&shader).unwrap();
    let mut records = vec![];
    for use_static in [false, true] {
        if use_static {
            // Replace the sampler table with s1 then s0, in declaration order.
            root.parameters.pop().unwrap();
            root.static_samplers = [1, 0]
                .map(|shader_register| StaticSampler {
                    shader_register,
                    ..StaticSampler::default()
                })
                .to_vec();
        }
        let recipe = PsoRecipe::Compute {
            rs_hash: blob(&root.to_rts0()),
            cs_hash: blob(&shader),
            pin_tg: false,
            immut_opt: false,
        };
        let frame = encode_framed_payload(&encode_recipe(&recipe));
        // Repeated records must not inflate either denominator.
        records.extend_from_slice(&frame);
        records.extend_from_slice(&frame);
    }
    fs::write("records.p2m", records).unwrap();
}
