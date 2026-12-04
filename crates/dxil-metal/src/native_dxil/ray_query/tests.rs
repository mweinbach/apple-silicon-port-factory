use super::super::*;
use crate::{
    runtime::DescriptorTableEntry as Slot, CompileOptions, RootSignature, RootSignatureDesc,
};
use ir::{Data, Inst, Op, Shader, Value, BYTE, UINT};

const ORIGINAL: &[u8] = include_bytes!("../../../../d3d12-metal/tests/fixtures/rayquery.cs.dxil");

const STATE: &[u8] =
    include_bytes!("../../../../d3d12-metal/tests/fixtures/rayquery_state.cs.dxil");

const TABLE: &[u8] =
    include_bytes!("../../../../d3d12-metal/tests/fixtures/rayquery_table.cs.dxil");
const HEAP: &[u8] = include_bytes!("../../../../d3d12-metal/tests/fixtures/rayquery_heap.cs.dxil");

fn import(bytes: &[u8]) -> Shader {
    let c = dxbc::Container::parse(bytes).unwrap();
    let bits = crate::bitcode::dxil_part_bitcode(c.part(dxbc::FOURCC_DXIL).unwrap()).unwrap();
    decode::import(&stream::module(bits).unwrap(), &c, c.program().unwrap()).unwrap()
}

fn translated(bytes: &[u8]) -> Result<Translation> {
    let root = RootSignature::new_deferred(RootSignatureDesc::from_blob(bytes).unwrap());
    translate(&CompileRequest::new(
        bytes,
        Some(&root),
        &CompileOptions::default(),
    ))
}

#[test]
fn original_query_uses_read_only_root_and_table_headers() {
    let t = translated(ORIGINAL).unwrap();
    assert_eq!(
        t.reflection.info,
        StageInfo::Compute {
            threadgroup_size: [8, 1, 1]
        }
    );
    assert!(t.reflection.json.is_empty());
    let scenes: Vec<_> = t
        .access
        .iter()
        .filter(|r| r.kind == ResourceKind::AccelerationStructure)
        .collect();
    assert_eq!(scenes.len(), 2);
    assert!(scenes
        .iter()
        .all(|r| r.read && !r.write && !r.sampled && !r.texel_load));
    assert_eq!(
        (scenes[0].register, scenes[0].binding),
        (
            0,
            Binding::Table {
                offset: 0,
                index: 0
            }
        )
    );
    assert_eq!(
        (scenes[1].register, scenes[1].binding),
        (1, Binding::Root { offset: 8 })
    );
    assert_eq!(t.msl.matches("PFIntersectionQuery q").count(), 2);
    assert!(t.msl.contains("q.reset(world, header->scene"));
    assert!(t.msl.contains("get_committed_user_instance_id()"));
    assert!(t.msl.contains("get_committed_instance_id()"));
    let slot = Slot::buffer(0x1200, 0);
    scenes[0].check_descriptor(&slot).unwrap();
    scenes[0].check_descriptor(&Slot::NULL).unwrap();
    for bad in [
        ResourceAccess {
            comparison: true,
            ..scenes[0].clone()
        },
        ResourceAccess {
            zero_bias: true,
            ..scenes[0].clone()
        },
        ResourceAccess {
            atomic: true,
            ..scenes[0].clone()
        },
    ] {
        assert!(bad.check_descriptor(&slot).is_err());
    }
    for bad in [
        Slot::buffer(0x1204, 0),
        Slot::buffer(0x1200, 256),
        Slot {
            texture_view_id: 1,
            ..slot
        },
    ] {
        assert!(scenes[0].check_descriptor(&bad).is_err());
    }
    assert!(scenes[1].check_descriptor(&slot).is_err());
}

fn rewrite_part(tag: [u8; 4], edit: impl FnOnce(&mut [u8])) -> Vec<u8> {
    let c = dxbc::Container::parse(ORIGINAL).unwrap();
    let mut data = c.part(tag).unwrap().to_vec();
    edit(&mut data);
    let parts: Vec<_> = c
        .parts
        .iter()
        .map(|p| (p.fourcc, if p.fourcc == tag { &data[..] } else { p.data }))
        .collect();
    dxbc::build_container(&parts)
}

#[test]
fn container_guards_stay_narrow() {
    let missing = rewrite_part(*b"SFI0", |d| d.fill(0));
    assert!(matches!(translated(&missing), Err(Error::Invalid(e)) if e.contains("tier 1.1")));
    let extra = rewrite_part(*b"SFI0", |d| d[7] |= 0x80);
    assert!(
        matches!(translated(&extra), Err(Error::Unsupported(e)) if e.contains("feature flags"))
    );
    let raw = rewrite_part(*b"PSV0", |d| {
        let word = |i| u32::from_le_bytes(d[i..i + 4].try_into().unwrap()) as usize;
        let count = 4 + word(0);
        let stride = word(count + 4);
        let kind = (0..word(count))
            .map(|n| count + 8 + n * stride + 16)
            .find(|&i| word(i) == 16)
            .unwrap();
        d[kind..kind + 4].copy_from_slice(&11u32.to_le_bytes());
    });
    assert!(matches!(translated(&raw), Err(Error::Invalid(e)) if e.contains("PSV0 disagrees")));
}

fn call(ir: &mut Shader, wanted: u32) -> &mut Inst {
    ir.blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .find(|i| matches!(i.op, Op::Dx{opcode,..} if opcode==wanted))
        .unwrap()
}

fn rejected(edit: impl FnOnce(&mut Shader)) -> Error {
    reject(ORIGINAL, edit)
}

fn reject(bytes: &[u8], edit: impl FnOnce(&mut Shader)) -> Error {
    let root = RootSignature::new_deferred(RootSignatureDesc::from_blob(bytes).unwrap());
    let mut ir = import(bytes);
    edit(&mut ir);
    let err = verify::check(&ir, Some(&root))
        .err()
        .expect("bad query should fail verification");
    assert!(err.to_string().contains("block "), "{err}");
    err
}

#[test]
fn reject_forged_escaped_and_uninitialized_queries() {
    let e = rejected(|ir| {
        let flags = call(ir, 178).args[0];
        call(ir, 180).args[0] = flags;
    });
    assert!(matches!(e, Error::Invalid(s) if s.contains("allocateRayQuery")));
    let e = rejected(|ir| {
        let t = call(ir, 179);
        t.args[3] = t.args[0];
    });
    assert!(matches!(e, Error::Unsupported(s) if s.contains("escapes")));
    let e = rejected(|ir| {
        for b in &mut ir.blocks {
            b.code
                .retain(|i| !matches!(i.op, Op::Dx { opcode: 179, .. }));
        }
    });
    assert!(matches!(e, Error::Unsupported(s) if s.contains("before TraceRayInline")));
    let e = rejected(|ir| {
        let face = call(ir, 192);
        let Op::Dx { callee, .. } = face.op else {
            unreachable!()
        };
        call(ir, 180).op = Op::Dx {
            opcode: 192,
            callee,
        };
    });
    assert!(matches!(e, Error::Unsupported(s) if s.contains("before Proceed")));
}

#[test]
fn reject_wrong_kind_signature_component_and_flags() {
    let e = rejected(|ir| {
        let buf = call(ir, 139).args[0];
        call(ir, 179).args[1] = buf;
    });
    assert!(matches!(e, Error::Invalid(s) if s.contains("acceleration structure SRV")));
    let e = rejected(|ir| {
        let Op::Dx { callee, .. } = call(ir, 180).op else {
            unreachable!()
        };
        ir.values[callee].data = Data::Function("dx.op.rayQuery_Proceed.i32".into());
    });
    assert!(matches!(e, Error::Invalid(s) if s.contains("expected dx.op.rayQuery_Proceed.i1")));
    let e = rejected(|ir| {
        let id = ir.values.len();
        ir.values.push(Value {
            ty: BYTE,
            data: Data::Bits(2),
        });
        call(ir, 194).args[1] = id;
    });
    assert!(matches!(e, Error::Invalid(s) if s.contains("component 2")));
    let flags = |fixed, dynamic| {
        rejected(|ir| {
            let id = ir.values.len();
            for bits in [fixed, dynamic] {
                ir.values.push(Value {
                    ty: UINT,
                    data: Data::Bits(bits),
                });
            }
            call(ir, 178).args[0] = id;
            call(ir, 179).args[2] = id + 1;
        })
    };
    for (fixed, dynamic) in [(1, 2), (1, 64), (64, 128), (16, 32), (256, 16), (256, 512)] {
        assert!(
            matches!(flags(fixed,dynamic), Error::Invalid(s) if s.contains("mutually exclusive"))
        );
    }
    assert!(matches!(flags(0,0x400), Error::Unsupported(s) if s.contains("outside DXR 1.1")));
}

#[test]
fn sm66_state_input_exercises_every_inline_opcode_and_nonzero_table_offset() {
    use std::collections::BTreeSet;
    let ir = import(STATE);
    let ops: BTreeSet<_> = ir
        .blocks
        .iter()
        .flat_map(|b| &b.code)
        .filter_map(|i| match i.op {
            Op::Dx { opcode, .. } if super::is_opcode(opcode) => Some(opcode),
            _ => None,
        })
        .collect();
    assert_eq!(ops, (178..=212).chain([214, 215]).collect());
    let t = translated(STATE).unwrap();
    let table = t
        .access
        .iter()
        .find(|r| r.space == 2 && r.register == 3)
        .unwrap();
    assert_eq!(table.kind, ResourceKind::AccelerationStructure);
    assert_eq!(
        table.binding,
        Binding::Table {
            offset: 0,
            index: 2
        }
    );
    assert!(table.read && !table.write);
    assert_eq!(t.msl.matches("PFIntersectionQuery q").count(), 2);
    assert_eq!(t.msl.matches(".trace(").count(), 3);
}

#[test]
fn reject_malformed_scene_annotation_and_transform_indices() {
    for (arg, ty, value, diagnostic) in [
        (1, UINT, 3, "matrix row 3"),
        (2, BYTE, 4, "matrix column 4"),
    ] {
        let err = reject(STATE, |ir| {
            let id = ir.values.len();
            ir.values.push(Value {
                ty,
                data: Data::Bits(value),
            });
            call(ir, 186).args[arg] = id;
        });
        assert!(matches!(err, Error::Invalid(s) if s.contains(diagnostic)));
    }

    for (basic, detail) in [(11, 0), (16 | 0x100, 0), (16, 1)] {
        let err = reject(STATE, |ir| change_scene_annotation(ir, basic, detail));
        assert!(
            matches!(err, Error::Invalid(s) if s.contains("annotation") && s.contains("disagrees"))
        );
    }
}

fn change_scene_annotation(ir: &mut Shader, basic: u32, detail: u32) {
    let scene = call(ir, 179).args[1];
    let properties = ir
        .blocks
        .iter()
        .flat_map(|b| &b.code)
        .find(|i| i.result == Some(scene))
        .unwrap()
        .args[1];
    let n = ir.values.len();
    for word in [basic, detail] {
        ir.values.push(Value {
            ty: UINT,
            data: Data::Bits(word.into()),
        });
    }
    ir.values[properties].data = Data::Aggregate(vec![n, n + 1]);
}

#[test]
fn indexed_scene_contracts_use_checked_absolute_selectors() {
    for (bytes, space, register, binding) in [
        (
            TABLE,
            2,
            3,
            Binding::Table {
                offset: 8,
                index: 2,
            },
        ),
        (HEAP, u32::MAX, u32::MAX, Binding::Heap { index: 5 }),
    ] {
        let t = translated(bytes).unwrap();
        let r = t
            .access
            .iter()
            .find(|r| r.kind == ResourceKind::AccelerationStructure)
            .unwrap();
        assert_eq!((r.space, r.register, r.binding), (space, register, binding));
        assert_eq!(r.count, Some(3));
        assert!(r.nonuniform && r.index_value.is_some() && r.read && !r.write);
        r.check_descriptor(&Slot::NULL).unwrap();
        r.check_descriptor(&Slot::buffer(0x1000, 0)).unwrap();
        assert!(r.check_descriptor(&Slot::buffer(0x1000, 32)).is_err());
    }
}

#[test]
fn direct_scene_requires_exact_srv_annotation_and_tier_evidence() {
    for (basic, detail) in [(16 | 0x1000, 0), (16 | 0x100, 0), (16, 1), (11, 0)] {
        let err = reject(HEAP, |ir| change_scene_annotation(ir, basic, detail));
        assert!(matches!(err, Error::Invalid(s) if s.contains("acceleration structure")));
    }
    let c = dxbc::Container::parse(HEAP).unwrap();
    let p = c.program().unwrap();
    let mut ir = import(HEAP);
    assert!(!super::has_scene(&ir));
    let err = super::check_profile(&ir, p, &c, 1 << 30).unwrap_err();
    assert!(matches!(err, Error::Invalid(s) if s.contains("shader flag")));
    ir.blocks.clear();
    let err = super::check_profile(&ir, p, &c, (1 << 30) | (1 << 25)).unwrap_err();
    assert!(matches!(err, Error::Unsupported(s) if s.contains("without")));
}

#[test]
fn initialization_must_hold_on_every_incoming_edge() {
    let e = reject(STATE, |ir| {
        // Limit the independent trace and its first (unused) Proceed to
        // the conditional Abort arm. The query still dominates its reads
        // after the loop, but the other path never initialized it.
        let query = call(ir, 178).result.unwrap();
        let arm = call(ir, 181).loc.block;
        let mut moved = vec![];
        for block in &mut ir.blocks {
            let mut keep = vec![];
            for i in block.code.drain(..) {
                if matches!(
                    i.op,
                    Op::Dx {
                        opcode: 179 | 180,
                        ..
                    }
                ) && i.args[0] == query
                    && moved.len() < 2
                {
                    moved.push(i);
                } else {
                    keep.push(i);
                }
            }
            block.code = keep;
        }
        assert_eq!(moved.len(), 2);
        ir.blocks[arm].code.extend(moved);
    });
    assert!(matches!(e, Error::Unsupported(s) if s.contains("before TraceRayInline")));
}

#[test]
fn optimizer_preserves_order_and_identity_even_with_unused_proceed_results() {
    fn effects(ir: &Shader) -> Vec<(usize, usize, u32, usize)> {
        ir.blocks
            .iter()
            .flat_map(|b| &b.code)
            .filter_map(|i| match i.op {
                Op::Dx { opcode, .. } if super::is_opcode(opcode) => Some((
                    i.loc.block,
                    i.loc.instruction,
                    opcode,
                    i.result.filter(|_| opcode == 178).unwrap_or(i.args[0]),
                )),
                _ => None,
            })
            .collect()
    }
    let root = RootSignature::new_deferred(RootSignatureDesc::from_blob(STATE).unwrap());
    let mut ir = import(STATE);
    let before = effects(&ir);
    let mut plan = verify::check(&ir, Some(&root)).unwrap();
    optimize::run(&mut ir, Some(&root), &mut plan, Passes::default()).unwrap();
    assert_eq!(effects(&ir), before);
}

#[test]
fn constant_ray_domain_diagnostics() {
    let edit = |values: &[(usize, f32)]| {
        rejected(|ir| {
            for &(arg, value) in values {
                let id = ir.values.len();
                ir.values.push(Value {
                    ty: ir::FLOAT,
                    data: Data::Bits(value.to_bits().into()),
                });
                call(ir, 179).args[arg] = id;
            }
        })
    };
    assert!(matches!(edit(&[(8, f32::NAN)]), Error::Invalid(s) if s.contains("NaN")));
    assert!(
        matches!(edit(&[(5, f32::INFINITY)]), Error::Unsupported(s) if s.contains("non-finite"))
    );
    assert!(matches!(edit(&[(7, -0.5)]), Error::Invalid(s) if s.contains("negative")));
    assert!(matches!(edit(&[(7, 2.),(11, 1.)]), Error::Invalid(s) if s.contains("TMin exceeds")));
}
