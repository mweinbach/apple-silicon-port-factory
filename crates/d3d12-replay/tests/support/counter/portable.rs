//! Optional caller-inspected 8×8 append kernel. Select exactly one lane
//! so even a bytewise comparison is independent of ticket scheduling.
use super::*;
use dxil_metal::pso_manifest::{PortablePsoManifest, PsoRecipe};
use std::env;

pub(super) fn answer() -> Option<u32> {
    env::var_os("PORT_TEST_COUNTER_PIXEL_WORD").map(|s| s.to_str().unwrap().parse().unwrap())
}

pub(super) fn input() -> (Vec<u8>, RootSignatureDesc) {
    let manifest =
        PortablePsoManifest::load(env::var_os("PORT_NATIVE_DXIL_MANIFEST").unwrap()).unwrap();
    assert!(manifest.clean_tail);
    let key = u128::from_str_radix(&env::var("PORT_TEST_COUNTER_CS").unwrap(), 16).unwrap();
    let mut roots = manifest.entries.iter().filter_map(|e| match e.recipe {
        PsoRecipe::Compute {
            cs_hash, rs_hash, ..
        } if cs_hash == key => Some(rs_hash),
        _ => None,
    });
    let root = roots.next().expect("missing compute recipe");
    assert!(roots.all(|r| r == root), "ambiguous root signature");
    let desc = RootSignatureDesc::from_blob(&manifest.read_blob(root).unwrap()).unwrap();
    let replay_root = dxil_metal::hash::hash128(&desc.to_rts0());
    eprintln!("portable counter input {key:032x}, root {root:032x}, replay root {replay_root:032x}");
    (manifest.read_blob(key).unwrap(), desc)
}

pub(super) fn image(list: &mut CommandList) -> (Arc<Resource>, Arc<Resource>) {
    let t = resource(
        ResourceDesc {
            Dimension: dim::TEXTURE2D,
            Width: 8,
            Height: 8,
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: 2,
            SampleCount: 1,
            ..Default::default()
        },
        hp::DEFAULT,
    );
    let (levels, n) = copyable_footprints(&t.desc, 0, 1, 0).unwrap();
    let f = levels[0].footprint;
    let mut pixels = vec![0; n as usize];
    let off = f.offset as usize + 5 * f.row_pitch as usize + 3 * 16;
    pixels[off..off + 4].copy_from_slice(&1f32.to_le_bytes());
    let src = upload(&pixels);
    list.copy_texture_region(
        CopyLoc::Subresource(&t, 0),
        [0; 3],
        CopyLoc::Footprint(&src, f),
        None,
    )
    .unwrap();
    (t, src)
}
