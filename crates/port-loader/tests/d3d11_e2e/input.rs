//! Read the actual missing IA lanes back as float32 bits. The two inputs
//! have the same DXGI format and different widths in the original signature.
//! D3D11.3 Functional Specification section 19.1.3.3 defines the defaults.
use super::{
    check_prerequisites, compile_c_source, run_guest, shader_playback, with_shader, words, TempDir,
};
use dxil_metal::dxbc::build_container;
use std::path::Path;

#[test]
fn d3d11_e2e_float2_input_defaults() {
    let Some(zig) = check_prerequisites() else {
        return;
    };
    exercise(&zig, false);
}

pub(super) fn exercise(zig: &Path, prepared: bool) {
    let mut input = words(&[
        3, 8, 80, 0, 0, 3, 0, 0xf0f, // POSITION.xyzw
        89, 0, 0, 3, 1, 0x407, // VALUE0.xyz, reads z
        89, 1, 0, 3, 2, 0xe0f, // VALUE1.xyzw, reads yzw
    ]);
    input.extend_from_slice(b"POSITION\0VALUE\0\0");
    let mut output = words(&[2, 8, 56, 0, 0, 3, 0, 15, 62, 0, 1, 3, 1, 15]);
    output.extend_from_slice(b"VALUE\0SV_Position\0\0\0");
    #[rustfmt::skip]
    let vs = words(&[
        0x10040, 34,
        0x0300005f, 0x001010f2, 0, // dcl_input v0.xyzw
        0x0300005f, 0x00101072, 1, // dcl_input v1.xyz
        0x0300005f, 0x001010f2, 2, // dcl_input v2.xyzw
        0x03000065, 0x001020f2, 0, // dcl_output o0.xyzw
        0x04000067, 0x001020f2, 1, 1, // dcl_output_siv o1.xyzw, position
        0x05000036, 0x00102012, 0, 0x00101aa6, 1, // mov o0.x, v1.zzzz
        0x05000036, 0x001020e2, 0, 0x00101e46, 2, // mov o0.yzw, v2
        0x05000036, 0x001020f2, 1, 0x00101e46, 0, // mov o1, v0
        0x0100003e,
    ]);
    let vs = build_container(&[(*b"ISGN", &input), (*b"OSGN", &output), (*b"SHDR", &vs)]);
    let mut input = words(&[1, 8, 32, 0, 0, 3, 0, 0xf0f]);
    input.extend_from_slice(b"VALUE\0\0\0");
    let mut output = words(&[1, 8, 32, 0, 0, 3, 0, 15]);
    output.extend_from_slice(b"SV_Target\0\0\0");
    #[rustfmt::skip]
    let ps = words(&[
        0x40, 14,
        0x03000862, 0x001010f2, 0, // dcl_input_ps constant v0.xyzw
        0x03000065, 0x001020f2, 0, // dcl_output o0.xyzw
        0x05000036, 0x001020f2, 0, 0x00101e46, 0, // mov o0, v0
        0x0100003e,
    ]);
    let ps = build_container(&[(*b"ISGN", &input), (*b"OSGN", &output), (*b"SHDR", &ps)]);
    let src = with_shader("vs", &vs, include_str!("input.c"));
    let src = with_shader("ps", &ps, &src);
    let tmp = TempDir::new("inputs");
    let exe = compile_c_source(zig, tmp.path(), "inputs", &src);
    let report = run_guest(tmp.path(), &exe, true, &["vs", "ps"], |log, _| {
        assert!(
            log.contains("D3D11_INPUT: 32 exact float4 pixels (0,-4,0,1)"),
            "{log}"
        );
    });
    if prepared {
        shader_playback::verify_playback(&report, 2, 1);
    }
}
