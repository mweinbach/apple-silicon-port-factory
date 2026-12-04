//! Project-owned SM4/5 token programs. Both profiles implement
//! VS(position, color) -> (position, color), PS(color) -> color * b0[0].
//! Keep the token declarations and signatures visible beside the tests.
use super::*;
use dxil_metal::dxbc::build_container;

fn words(w: &[u32]) -> Vec<u8> {
    w.iter().copied().flat_map(u32::to_le_bytes).collect()
}

// Each float4 occupies a full register. Outputs use the inverse read/write mask.
fn signature(input: bool, rows: &[(&str, u32, u32, u32)]) -> Vec<u8> {
    let mut table = words(&[rows.len() as u32, 8]);
    let mut names = vec![];
    for &(name, index, system, reg) in rows {
        let offset = (8 + 24 * rows.len() + names.len()) as u32;
        table.extend(words(&[offset, index, system, 3, reg, if input { 0x0f0f } else { 15 }]));
        names.extend(name.bytes());
        names.push(0);
    }
    table.extend(names);
    table.resize(table.len().next_multiple_of(4), 0);
    table
}

pub(super) fn pair(model: u32) -> (Vec<u8>, Vec<u8>) {
    assert!(matches!(model, 4 | 5));
    let tag = if model == 4 { *b"SHDR" } else { *b"SHEX" };
    let build = |stage: u32, input: Vec<u8>, output: Vec<u8>, body: &[u32]| {
        let mut code = words(&[(stage << 16) | (model << 4), 2 + body.len() as u32]);
        code.extend(words(body));
        signed(&build_container(&[(*b"ISGN", &input), (*b"OSGN", &output), (tag, &code)]))
    };
    let color = ("COLOR", 1, 0, 1);
    #[rustfmt::skip]
    let vs = build(1, signature(true, &[("POSITION", 0, 0, 0), color]),
        signature(false, &[("SV_Position", 0, 1, 0), color]), &[
        0x0300005f, 0x1010f2, 0,                // dcl_input v0.xyzw
        0x0300005f, 0x1010f2, 1,                // dcl_input v1.xyzw
        0x04000067, 0x1020f2, 0, 1,             // dcl_output_siv o0.xyzw, position
        0x03000065, 0x1020f2, 1,                // dcl_output o1.xyzw
        0x05000036, 0x1020f2, 0, 0x101e46, 0,   // mov o0, v0
        0x05000036, 0x1020f2, 1, 0x101e46, 1,   // mov o1, v1
        0x07000000, 0x102042, 1, 0x101e46, 1, 0x101e46, 0, // add o1.z, v1.z, v0.z
        0x07000038, 0x102082, 1, 0x101e46, 1, 0x101e46, 0, // mul o1.w, v1.w, v0.w
        0x0100003e,                             // ret
    ]);
    #[rustfmt::skip]
    let ps = build(0, signature(true, &[("Color", 1, 0, 1)]),
        signature(false, &[("SV_Target", 0, 0, 0)]), &[
        0x04000059, 0x208e46, 0, 1,              // dcl_constantBuffer cb0[1]
        0x03001062, 0x1010f2, 1,                 // dcl_input_ps linear v1.xyzw
        0x03000065, 0x1020f2, 0,                 // dcl_output o0.xyzw
        0x08000038, 0x1020f2, 0, 0x101e46, 1, 0x208e46, 0, 0, // mul o0, v1, cb0[0]
        0x0100003e,
    ]);
    (vs, ps)
}

pub(super) fn desc<'a>(vs: &'a [u8], ps: &'a [u8], components: u32) -> GraphicsDesc<'a> {
    let mut d = super::desc(vs, ps);
    d.input_layout.remove(1);
    d.input_layout[0].format = match components {
        2 => 16, // R32G32_FLOAT
        3 => 6,  // R32G32B32_FLOAT
        4 => RGBA32_FLOAT,
        _ => unreachable!(),
    };
    d.input_layout[1].format = RGBA32_FLOAT;
    d.input_layout[1].input_slot = 5;
    d
}

pub(super) fn buffers(components: u32) -> (Resource, u32, Resource, u32) {
    // The nonzero vertex start skips the first position and color. The blue
    // gradient and alpha check that missing z and w fetch as zero and one.
    let mut vertices = vec![0f32; components as usize];
    let mut colors = vec![0f32; 4];
    for (i, [x, y]) in [[-1., -1.], [3., -1.], [-1., 3.]].into_iter().enumerate() {
        vertices.extend_from_slice(&[x, y, 0., 1.][..components as usize]);
        colors.extend([1., 1., i as f32 * 0.25, 1.]);
    }
    let floats = |v: &[f32]| upload(&v.iter().map(|x| x.to_bits()).collect::<Vec<_>>());
    (floats(&vertices), 4 * components, floats(&colors), 16)
}
