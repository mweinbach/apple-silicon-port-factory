use super::*;
use Register::*;

const END: u32 = 0xffff;
const VS1: &[u32] = &[
    0xfffe0101, 20, 0xc00f0000, 0x90e40000, 0xa0e40004, // m4x4 oPos, v0, c4
    1, 0xe0030000, 0x90e40007, // mov oT0.xy, v7
    END,
];
const PS1: &[u32] = &[
    0xffff0101, 66, 0xb00f0000, // tex t0
    5, 0x811f0000, 0xb0e40000, 0xa0e40002, // mul_x2_sat r0, t0, c2
    END,
];
const PAIRED: &[u32] = &[
    0xffff0103, 66, 0xb00f0000, // tex t0
    69, 0xb00f0001, 0xb0e40000, // texreg2ar t1, t0
    1, 0x800f0000, 0xb0e40001, // mov r0, t1
    5, 0x80070000, 0x80e40000, 0xa0e40000, // mul r0.rgb, r0, c0
    0x40000001, 0x80080000, 0x80aa0000, // +mov r0.a, r0.b
    END,
];
const SINCOS: &[u32] = &[
    0xfffe0200, 0x0200001f, 0x80000000, 0x900f0000, 0x05000051, 0xa00f0001, 0xb5d00d01, 0xb7b60b61,
    0x3b2aaaab, 0x39888889, 0x05000051, 0xa00f0002, 0xbcaaaaab, 0xbe000000, 0x3f800000, 0x3f000000,
    0x04000025, 0x80030000, 0x90000000, 0xa0e40001, 0xa0e40002, 0x02000001, 0xc0030000, 0x80e40000,
    0x02000001, 0xc00c0000, 0x90e40000, END,
];
const VS2: &[u32] = &[
    0xfffe0200, 0x0200001f, 0x80000000, 0x900f0002, // dcl_position v2
    0x0200001f, 0x80000005, 0x900f0000, 0x02000001, 0xc00f0000, 0x90e40002, 0x02000001, 0xe0030000,
    0x90e40000, END,
];
const PS2: &[u32] = &[
    0xffff0200, 0x0200001f, 0x80000000, 0xb0030000, // dcl t0.xy
    0x0200001f, 0x90000000, 0xa00f0803, // dcl_2d s3
    0x03000042, 0x800f0000, 0xb0e40000, 0xa0e40803, 0x02000001, 0x800f0800,
    0x80c60000, // mov oC0, r0.zyxw
    END,
];
const VS3: &[u32] = &[
    0xfffe0300, 0x0200001f, 0x80000000, 0x900f0001, 0x0200001f, 0x80000000,
    0xe00f0005, // position o5
    0x0200001f, 0x80020005, 0xe0030000, // texcoord2 o0.xy
    0x02000001, 0xe00f0005, 0x90e40001, 0x02000001, 0xe0030000, 0xa0e40003, END,
];
const PS3: &[u32] = &[
    0xffff0300, 0x0200001f, 0x80020005, 0x90030004, // texcoord2 v4.xy
    0x05000051, 0xa00f0004, 0x3f800000, 0, END, 0x80000000, // def c4
    0x01000028, 0xe0e40801, // if b1
    0x02000001, 0x800f0000, 0x90500004, // v4.xxyy
    42, 0x02000001, 0x800f0000, 0xa0e40004, 43, 0x01000026, 0xf0e40002, // rep i2
    0x03000002, 0x800f0000, 0x80e40000, 0xa0e40001, 39, 0x02000001, 0x800f0800, 0x80e40000, END,
];

fn bytes(w: &[u32]) -> Vec<u8> {
    w.iter().flat_map(|x| x.to_le_bytes()).collect()
}

#[test]
fn portable_metadata_keeps_each_register_file_without_source() {
    use crate::wire::{Reader, Writer};
    for fixture in [VS1, PS1, PAIRED, VS2, SINCOS, PS2, VS3, PS3] {
        let bytes = bytes(fixture);
        for optimize in [false, true] {
            let mut t = translate_with_options(&bytes, optimize).unwrap();
            let meta = t.metadata(&bytes, optimize);
            assert_eq!(meta.stage_key, t.stage_key(&bytes));
            t.msl.clear();
            assert_eq!(meta.translation, t);
            let mut w = Writer::default();
            encode_metadata(&mut w, &meta);
            let decode = |b: &[u8]| decode_metadata(&mut Reader::new(b));
            assert_eq!(decode(&w.buf).unwrap(), meta);
            for n in 0..w.buf.len() {
                assert!(decode(&w.buf[..n]).is_err());
            }
            w.buf.push(0);
            assert!(decode(&w.buf).is_err());
            w.buf.pop();
            w.buf[1] ^= 1;
            assert!(decode(&w.buf).is_err(), "stale ABI");
        }
    }
}

#[test]
fn portable_metadata_rejects_impossible_stage_interfaces() {
    use crate::wire::{Reader, Writer};
    let input = bytes(PS3);
    let m = translate(&input).unwrap().metadata(&input, true);
    let changes: &[fn(&mut Translation)] = &[
        |t| t.outputs[0].mask = 1,
        |t| t.inputs[0].semantic = Some(Semantic::POSITION),
        |t| {
            t.inputs.push(Io {
                register: Register::Input(5),
                ..t.inputs[0]
            })
        },
        |t| t.bindings.relative_floats = true,
        |t| t.bindings.ints = vec![16],
        |t| t.bindings.bools = vec![1, 1],
        |t| t.bindings.floats = vec![2, 1],
    ];
    for change in changes {
        let mut bad = m.clone();
        change(&mut bad.translation);
        let mut w = Writer::default();
        encode_metadata(&mut w, &bad);
        assert!(decode_metadata(&mut Reader::new(&w.buf)).is_err());
    }
}

#[test]
fn portable_key_separates_requests_even_when_the_msl_matches() {
    let input = bytes(VS1);
    let key = artifact_key("a", &input, ShaderStage::Vertex, true);
    assert_ne!(key, artifact_key("b", &input, ShaderStage::Vertex, true));
    assert_ne!(key, artifact_key("a", &input, ShaderStage::Fragment, true));
    assert_ne!(key, artifact_key("a", &input, ShaderStage::Vertex, false));
    let mut commented = VS1.to_vec();
    commented.insert(commented.len() - 1, 0xfffe);
    let commented = bytes(&commented);
    assert_eq!(
        translate(&input).unwrap().msl,
        translate(&commented).unwrap().msl
    );
    assert_ne!(
        key,
        artifact_key("a", &commented, ShaderStage::Vertex, true)
    );
}

#[test]
fn frame_only_at_instruction_boundaries() {
    for fixture in [VS1, PS1, PAIRED, VS2, SINCOS, PS2, VS3, PS3] {
        let mut w = vec![fixture[0], 0x0003fffe, 0x42415443, END, 0xffffffff];
        w.extend(&fixture[1..]);
        assert_eq!(collect_tokens(|n| Some(w[n])).unwrap(), w);
        let t = translate(&bytes(&w)).unwrap();
        assert_eq!(Some(t.version), detect(&bytes(&w)));
        for end in 0..w.len() {
            assert!(translate_words(&w[..end]).is_err(), "{end}");
            assert!(collect_tokens(|n| w[..end].get(n).copied()).is_err());
        }
        w.push(END);
        assert!(translate_words(&w)
            .unwrap_err()
            .message
            .contains("trailing"));
    }
    assert!(translate(&[0, 1, 254, 255, 0]).is_err());
    assert!(detect(b"DXBC").is_none());
    assert_eq!(
        collect_tokens(|i| Some(if i == 0 { 0xfffe0300 } else { 0 }))
            .unwrap_err()
            .word,
        65536
    );
}

#[test]
fn coissue_reads_pre_pair_values_and_dependent_texture_uses_its_own_stage() {
    let t = translate_words(PAIRED).unwrap();
    assert!(t.msl.contains("tex1.sample(s1, t0.wxxx.xy)"));
    assert_eq!(t.inputs.len(), 1);
    assert_eq!(t.bindings.samplers.len(), 2);
    assert!(t.msl.find("r0.w = r0.zzzz.w").unwrap() < t.msl.find("r0.xyz = pair9.xyz").unwrap());
    assert!(t.eliminated.is_empty());
    let mut bad = PAIRED.to_vec();
    bad[7] = 0x80080000; // the paired RGB write cannot initialize its sibling's source
    bad[11] = 0xb0e40001;
    assert!(translate_words(&bad)
        .unwrap_err()
        .message
        .contains("undefined Temp"));
    bad[13] = 1; // in sequence the same read is valid
    assert!(translate_words(&bad).is_ok());
    let mut overwritten = PAIRED.to_vec();
    overwritten.splice(16..16, [1, 0x800f0000, 0xa0e40001]);
    let t = translate_words(&overwritten).unwrap();
    assert_eq!(t.eliminated, [1, 3, 6, 9, 13]);
    assert!(t.bindings.samplers.is_empty());
}

#[test]
fn legacy_math_requires_the_right_model_and_coefficients() {
    let vs = translate_words(&[0xfffe0101, 78, 0xc00f0000, 0x90000000, END]).unwrap();
    assert!(vs.msl.contains("exp2(floor("));
    let vs = translate_words(SINCOS).unwrap();
    assert!(vs.msl.contains("cos(") && vs.msl.contains("sin("));
    assert_eq!(vs.bindings.constant_bytes(), 0);
    let mut modified = SINCOS.to_vec();
    modified[6] ^= 1;
    assert!(translate_words(&modified)
        .unwrap_err()
        .message
        .contains("SINCOS"));
    let mut dot = PAIRED[..6].to_vec();
    dot[3] = 85; // texdp3 t1, t0
    dot.extend([1, 0x800f0000, 0xb0e40001, END]);
    let t = translate_words(&dot).unwrap();
    assert!(t.msl.contains("dot(coord1.xyz, t0.xyz)"));
    assert_eq!(t.bindings.samplers.len(), 1);
    assert_eq!(t.inputs[1].mask, 7);
}

#[test]
fn stages_link_by_semantics_and_read_masks() {
    let vs = translate_words(VS1).unwrap();
    let ps = translate_words(PS1).unwrap();
    assert_eq!(
        vs.inputs[1],
        Io {
            register: Input(7),
            semantic: None,
            mask: 3
        }
    );
    assert_eq!(vs.bindings.floats, [4, 5, 6, 7]);
    assert!(vs.msl.contains("dot(v0, k.c[7])"));
    assert_eq!(
        ps.inputs[0],
        Io {
            register: Coord(0),
            semantic: Some(Semantic::texcoord(0)),
            mask: 3
        }
    );
    assert!(ps.msl.contains("saturate(") && ps.msl.contains("* 2.0f"));
    assert!(ps.uses_derivatives);
    validate_link(&vs, &ps).unwrap();
    let mut vs2 = translate_words(VS2).unwrap();
    assert_eq!(vs2.inputs[1].semantic, Some(Semantic::POSITION));
    let ps2 = translate_words(PS2).unwrap();
    assert_eq!(
        ps2.bindings.samplers,
        [SamplerBinding {
            register: 3,
            dimension: Dimension::D2
        }]
    );
    assert!(ps2.msl.contains("oC0 = r0.zyxw"));
    validate_link(&vs2, &ps2).unwrap();
    vs2.outputs[1].mask = 1;
    assert!(validate_link(&vs2, &ps2).unwrap_err().contains("mask"));
    let vs3 = translate_words(VS3).unwrap();
    validate_link(&vs3, &translate_words(PS3).unwrap()).unwrap();
    assert!(validate_link(&vs3, &ps2).is_err());
    assert!(validate_link(&ps, &vs).is_err());
}

#[test]
fn constants_keep_bits_and_pack_only_external_banks() {
    let t = translate_words(PS3).unwrap();
    assert!(t.msl.contains("as_type<float>(0x0000ffffu)"));
    assert!(t.msl.contains("as_type<float>(0x80000000u)"));
    assert!(t.msl.contains("if ((k.b[1] != 0))"));
    assert_eq!(t.bindings.floats, [1]);
    assert_eq!(t.bindings.ints, [2]);
    assert_eq!(t.bindings.bools, [1]);
    assert_eq!(t.bindings.constant_bytes(), 96);
    assert!(t.bindings.pack_constants(&[], &[], &[]).is_err());
    let b = t
        .bindings
        .pack_constants(&[[2.0; 4]; 2], &[[-7; 4]; 3], &[0, 1])
        .unwrap();
    assert_eq!(b[16..20], 2f32.to_le_bytes());
    assert_eq!(b[64..68], (-7i32).to_le_bytes());
    assert_eq!(b[84..88], 1i32.to_le_bytes());
    assert_eq!(b[88..96], [0; 8]);
}

#[test]
fn dead_write_removal_tracks_masks_and_preserves_discard() {
    let w = [
        0xffff0300, 0x02000001, 0x800f0000, 0xa0e40009, // overwritten in full
        0x02000001, 0x80030000, 0xa0e40001, 0x02000001, 0x800c0000, 0xa0e40002, 0x01000041,
        0x800f0000, 0x02000001, 0x800f0800, 0xa0e40000, END,
    ];
    let t = translate_words(&w).unwrap();
    let original = translate_with_options(&bytes(&w), false).unwrap();
    assert_eq!(original.bindings.floats, [0, 1, 2, 9]);
    assert_eq!(t.eliminated, [1]);
    assert_eq!(t.bindings.floats, [0, 1, 2]);
    assert!(t.discards && t.msl.contains("discard_fragment()"));
    assert_eq!(t, translate_words(&w).unwrap());
    assert_ne!(t.stage_key(&bytes(&w)), original.stage_key(&bytes(&w)));
    let mut commented = w.to_vec();
    commented.splice(1..1, [0x0001fffe, 42]);
    let with_comment = translate_words(&commented).unwrap();
    commented[2] = 43;
    let other = translate_words(&commented).unwrap();
    assert_eq!(with_comment.msl, other.msl);
    let key = other.stage_key(&bytes(&commented));
    commented[2] = 42;
    assert_ne!(key, with_comment.stage_key(&bytes(&commented)));
    let mut bad = w;
    bad[3] = 0x80e40009; // even dead instructions are checked
    assert_eq!(translate_words(&bad).unwrap_err().word, 1);
}

#[test]
fn local_control_folds_before_reflection_and_runtime_control_keeps_both_arms() {
    let mut w = PS3.to_vec();
    w.splice(
        10..10,
        [
            0x0200002f, 0xe00f0801, 0, // defb b1, false
            0x05000030, 0xf00f0002, 0, 0, 0, 0, // defi i2, 0,0,0,0
        ],
    );
    let t = translate_words(&w).unwrap();
    assert!(t.inputs.is_empty());
    assert_eq!(t.bindings, Bindings::default());
    assert!(!t.msl.contains("if (") && !t.msl.contains("for ("));
    assert_eq!(t.instructions - t.eliminated.len(), 1);
    let reference = translate_with_options(&bytes(&w), false).unwrap();
    assert_eq!(reference.inputs.len(), 1);
    assert_eq!(reference.bindings.floats, [1]);
    w[12] = 1;
    assert_eq!(translate_words(&w).unwrap().inputs.len(), 1);
    // Invalid even when DEFB makes the bad arm unreachable.
    w[12] = 0;
    w[23] = 0x80e40003;
    assert!(translate_words(&w).is_err());

    let mut dynamic = PS3.to_vec();
    dynamic.splice(10..10, [0x02000001, 0x800f0000, 0xa0e40009]);
    let t = translate_words(&dynamic).unwrap();
    assert_eq!(t.eliminated, [10]); // both arms overwrite the earlier r0
    assert_eq!(t.bindings.floats, [1]);
    dynamic.drain(18..22); // no ELSE, bypass needs c9
    let t = translate_words(&dynamic).unwrap();
    assert!(t.eliminated.is_empty());
    assert_eq!(t.bindings.floats, [1, 9]);
}

#[test]
fn copy_propagation_respects_partial_writes_swizzles_and_control_flow() {
    let w = [
        0xffff0200, 0x02000001, 0x80090001, 0xa0e40002, // mov r1.xw, c2
        0x03000005, 0x800f0000, 0x81ff0001, 0xa0e40003, // mul r0, -r1.w, c3
        0x03000002, 0x800f0000, 0x80000001, 0x80e40000, // add r0, r1.x, r0
        0x02000001, 0x800f0800, 0x80e40000, END,
    ];
    let t = translate_words(&w).unwrap();
    assert_eq!(t.eliminated, [1, 12]);
    assert!(t.msl.contains("(-k.c[2].wwww) * k.c[3]"));
    assert!(t.msl.contains("oC0 = (k.c[2].xxxx + r0)"));
    assert!(!t.msl.contains("float4 r1"));

    // Reading through an overlapping write or branch must observe the
    // current r1. Saturation also prevents forwarding the original c2.
    let mut changed = w.to_vec();
    changed.splice(4..4, [0x02000001, 0x80010001, 0xa0e40004]);
    let t = translate_words(&changed).unwrap();
    assert!(t.msl.contains("r1.wwww"));
    assert_eq!(t.bindings.floats, [2, 3, 4]);
    let mut branch = w.to_vec();
    branch[0] = 0xffff0300;
    branch.splice(
        4..4,
        [
            0x01000028, 0xe0e40800, 0x02000001, 0x80090001, 0xa0e40004, 43,
        ],
    );
    let t = translate_words(&branch).unwrap();
    assert!(t.msl.contains("r1.wwww"));
    assert_eq!(t.bindings.floats, [2, 3, 4]);
    let mut saturated = w;
    saturated[2] |= 1 << 20;
    assert!(translate_words(&saturated)
        .unwrap()
        .msl
        .contains("saturate(k.c[2])"));
}

#[test]
fn final_store_preserves_producer_saturation_and_declines_modified_copies() {
    let mut w = [
        0xffff0200, 0x03000005, 0x801f0000, 0xa0e40001, 0xa0e40002, 0x02000001, 0x800f0800,
        0x80e40000, END,
    ];
    let t = translate_words(&w).unwrap();
    let original = translate_with_options(&bytes(&w), false).unwrap();
    assert_eq!(t.eliminated, [5]);
    assert_eq!(t.outputs, original.outputs);
    assert_eq!(t.bindings, original.bindings);
    assert!(t.msl.contains("oC0 = saturate((k.c[1] * k.c[2]))"));
    assert!(!t.msl.contains("float4 r0"));
    w[7] = 0x80c60000;
    assert!(translate_words(&w).unwrap().eliminated.is_empty());
    w[7] = 0x80e40000;
    w[6] |= 1 << 20;
    assert!(translate_words(&w).unwrap().eliminated.is_empty());
}

#[test]
fn sm14_uses_destination_sampler_and_loses_alpha_at_phase() {
    let w = [
        0xffff0104, 66, 0x800f0003, 0xb0e40001, 0xfffd, 66, 0x800f0000, 0x89e40003, END,
    ];
    let t = translate_words(&w).unwrap();
    assert!(t.msl.contains("tex3.sample(s3, t1.xy)"));
    assert!(t.msl.contains("tex0.sample(s0, (r3 / r3.z).xy)"));
    let mut bad = w;
    bad[7] = 0x8ae40003;
    assert!(translate_words(&bad)
        .unwrap_err()
        .message
        .contains("undefined"));
}

#[test]
fn relative_constants_check_address_and_honor_local_definitions() {
    let w = [
        0xfffe0101, 81, 0xa00f0001, 0, 0, 0, 0, 1, 0xb0010000, 0x90000001, 1, 0xc00f0000,
        0xa0e42000, END,
    ];
    let t = translate_words(&w).unwrap();
    assert!(t.bindings.relative_floats);
    assert_eq!(t.bindings.constant_bytes(), 4096);
    assert!(t.msl.contains("if (index == 1) return c1"));
    assert!(t.msl.contains("uint(index) < 256u"));
    let mut bad = w;
    bad[8] = 0x80010000;
    assert!(translate_words(&bad)
        .unwrap_err()
        .message
        .contains("undefined Address"));
}

#[test]
fn errors_have_locations_and_do_not_accept_guessed_semantics() {
    let cases: &[(&[u32], usize, ErrorKind)] = &[
        (&[0xfffe0400, END], 0, ErrorKind::Unsupported),
        (
            &[0xffff0300, 0x01000001, 0x800f0800, END],
            1,
            ErrorKind::Invalid,
        ),
        (
            &[0xffff0300, 0x03000001, 0x800f0800, 0xa0e40000, 0, END],
            1,
            ErrorKind::Invalid,
        ),
        (
            &[0xffff0101, 0x40000001, 0x800f0000, 0x90e40000, END],
            1,
            ErrorKind::Unsupported,
        ),
        (&[0xffff0300, 0x10000001, END], 1, ErrorKind::Unsupported),
        (&[0xffff0300, 0x00001234, END], 1, ErrorKind::Unsupported),
        (
            &[0xfffe0101, 1, 0xc00f0000, 0x10e40000, END],
            3,
            ErrorKind::Invalid,
        ),
        (
            &[0xfffe0101, 1, 0xc00f0000, 0x90e40010, END],
            3,
            ErrorKind::Invalid,
        ),
        (
            &[0xffff0200, 0x02000001, 0x800f0800, 0x90e40000, END],
            1,
            ErrorKind::Invalid,
        ),
        (
            &[
                0xffff0200, 0x03000042, 0x800f0000, 0xa0e40000, 0xa0e40800, END,
            ],
            1,
            ErrorKind::Invalid,
        ),
        (&[0xffff0300, 42, END], 1, ErrorKind::Invalid),
        (&[0xfffe0101, END], 1, ErrorKind::Invalid),
    ];
    for &(w, word, kind) in cases {
        let e = translate_words(w).unwrap_err();
        assert_eq!((e.word, e.kind), (word, kind), "{w:x?} {e}");
        assert!(e.to_string().contains("byte "));
    }
    let mut missing_else = PS3.to_vec();
    missing_else.drain(15..19); // ELSE and the write to r0, leaving ENDIF intact
    assert!(translate_words(&missing_else)
        .unwrap_err()
        .message
        .contains("undefined Temp"));
}

#[cfg(target_os = "macos")]
#[test]
#[ignore = "requires Xcode Metal Toolchain"]
fn metal_compiles_both_lowerings() {
    use std::{
        io::Write,
        process::{Command, Stdio},
    };
    for w in [
        VS1,
        PS1,
        PAIRED,
        SINCOS,
        &[0xfffe0101, 78, 0xc00f0000, 0x90000000, END],
        VS2,
        PS2,
        VS3,
        PS3,
        &[0xffff0104, 66, 0x800f0000, 0xb0e40000, END],
        &[
            0xfffe0101, 81, 0xa00f0001, 0, 0, 0, 0, 1, 0xb0010000, 0x90000001, 1, 0xc00f0000,
            0xa0e42000, END,
        ],
    ] {
        for optimize in [false, true] {
            let t = translate_with_options(&bytes(w), optimize).unwrap();
            let mut child = Command::new("xcrun")
                .args([
                    "-sdk",
                    "macosx",
                    "metal",
                    "-std=metal4.0",
                    "-fno-fast-math",
                    "-c",
                    "-x",
                    "metal",
                    "-",
                    "-o",
                    "/dev/null",
                ])
                .stdin(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            child
                .stdin
                .take()
                .unwrap()
                .write_all(t.msl.as_bytes())
                .unwrap();
            let out = child.wait_with_output().unwrap();
            assert!(
                out.status.success(),
                "{}\n{}",
                t.msl,
                String::from_utf8_lossy(&out.stderr)
            );
        }
    }
}
