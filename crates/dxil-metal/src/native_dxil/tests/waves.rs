use super::*;
use ir::{Data, Op};

pub(super) const WAVES: &[u8] = include_bytes!("../fixtures/waves.dxil");

pub(super) fn wave_root() -> std::sync::Arc<RootSignature> {
    root(
        [RootDescriptorKind::Srv, RootDescriptorKind::Uav]
            .into_iter()
            .map(|kind| {
                Param::Descriptor(
                    kind,
                    RootDescriptor {
                        shader_register: 0,
                        register_space: 0,
                        flags: 0,
                    },
                )
            })
            .collect(),
    )
}

#[test]
fn original_waves_and_pipeline_width() {
    let rs = wave_root();
    let opts = CompileOptions::default();
    let req = CompileRequest::new(WAVES, Some(&rs), &opts);
    let t = crate::translate_native(&req).unwrap();
    assert_eq!(t.producer, crate::ShaderProducer::NativeDxil);
    assert!(t.msl.contains("[[thread_index_in_simdgroup]]"));
    assert!(t.msl.contains("[[threads_per_simdgroup]]"));
    assert!(t.msl.contains("simd_ballot"));
    assert!(!t.msl.contains("block_id"));
    let width = ComputeWaveRequirement::from_dxil(WAVES).unwrap();
    width.check(32).unwrap();
    for w in [0, 16, 64, 128] {
        assert!(width.check(w).unwrap_err().is_unsupported());
    }
    ComputeWaveRequirement::from_dxil(CONTROL)
        .unwrap()
        .check(16)
        .unwrap();
}

#[test]
fn metadata_disagreement_is_invalid() {
    let opts = CompileOptions::default();
    let rs = wave_root();
    for (tag, offset, value, why) in [
        (dxbc::FOURCC_PSV0, 20, 16u32, "WaveSize disagree"),
        (dxbc::FOURCC_SFI0, 0, 0u32, "omits WaveOps"),
    ] {
        let mut bytes = WAVES.to_vec();
        let part = dxbc::Container::parse(&bytes).unwrap().part(tag).unwrap();
        let at = part.as_ptr() as usize - bytes.as_ptr() as usize + offset;
        bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
        let e = translate(&CompileRequest::new(&bytes, Some(&rs), &opts)).unwrap_err();
        assert!(!e.is_unsupported() && e.to_string().contains(why), "{e}");
    }
}

#[test]
fn verifier_checks_wave_signature_immediates_undef_and_mask_type() {
    let rs = wave_root();
    for change in 0..4 {
        let mut ir = imported(WAVES);
        let i = ir
            .blocks
            .iter_mut()
            .flat_map(|b| &mut b.code)
            .find(|i| matches!(i.op, Op::Dx { opcode: 119, .. }))
            .unwrap();
        let Op::Dx { callee, .. } = i.op else {
            unreachable!()
        };
        let why = match change {
            0 => {
                ir.values[callee].data = Data::Function("dx.op.waveActiveOp.f32".into());
                "expected dx.op.waveActiveOp"
            }
            1 => {
                // The original i8 is shared with a resource binding constant.
                i.args[2] = ir.values.len();
                ir.values.push(ir::Value {
                    ty: ir::BYTE,
                    data: Data::Bits(2),
                });
                "wave signedness"
            }
            2 => {
                i.args[0] = ir
                    .values
                    .iter()
                    .position(|v| v.ty == ir::UINT && matches!(v.data, Data::Undef))
                    .unwrap();
                "live undef"
            }
            _ => {
                let ballot = ir
                    .blocks
                    .iter()
                    .flat_map(|b| &b.code)
                    .find(|i| matches!(i.op, Op::Dx { opcode: 116, .. }))
                    .unwrap();
                ir.values[ballot.result.unwrap()].ty = ir::Ty::Dimensions;
                "expected dx.op.waveActiveBallot"
            }
        };
        let e = verify::check(&ir, Some(&rs))
            .err()
            .expect("bad wave accepted")
            .to_string();
        assert!(
            e.contains(why) && e.contains("block ") && e.contains("opcode "),
            "{e}"
        );
    }
}

#[test]
fn selector_cannot_split_or_rejoin_a_wave() {
    let rs = wave_root();
    let mut ir = imported(WAVES);
    // A single-destination switch still forces the generic block selector.
    let dest = ir.blocks.len();
    let key = ir
        .values
        .iter()
        .position(|v| v.ty == ir::UINT && matches!(v.data, Data::Bits(_)))
        .unwrap();
    ir.blocks.last_mut().unwrap().exit = ir::Exit::Switch {
        selector: key,
        default: dest,
        cases: vec![],
    };
    ir.blocks.push(ir::Block::default());
    let plan = verify::check(&ir, Some(&rs)).unwrap();
    let e = emit::source(&ir, &plan, "selector").unwrap_err();
    assert!(
        e.is_unsupported() && e.to_string().contains("structured control flow"),
        "{e}"
    );
}
