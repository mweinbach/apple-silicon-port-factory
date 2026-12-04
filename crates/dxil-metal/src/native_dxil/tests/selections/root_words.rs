//! The same DXIL may bind b3 as immutable inline bytes, a root GPU address,
//! or a table CBV. Only the first layout permits command-time precision.
use super::*;

pub(super) const DXIL: &[u8] = include_bytes!("../../fixtures/root_slots66.dxil");

pub(super) fn signature(n: u32) -> Arc<RootSignature> {
    with_heaps(vec![
        Param::DescriptorTable(vec![slots(Class::Srv, 4, 5, n, 2)]),
        Param::Constants {
            shader_register: 3,
            register_space: 2,
            num_32bit_values: 8,
        },
    ])
}

#[test]
fn inline_selectors_rebase_once_and_wrap_before_checking_the_span() {
    for n in [5, u32::MAX] {
        let rs = signature(n);
        let opts = CompileOptions::default();
        let req = CompileRequest::new(DXIL, Some(&rs), &opts);
        for t in [
            translate_unoptimized(&req).unwrap(),
            translate(&req).unwrap(),
        ] {
            assert_eq!(t.access.len(), 5);
            for a in &t.access {
                let (offset, shift, mask, add, word, index) = match (a.class, a.binding) {
                    (
                        Class::Cbv,
                        Binding::Constants {
                            offset: 8,
                            words: 8,
                        },
                    ) => {
                        assert!(a.root_index.is_none());
                        continue;
                    }
                    (
                        Class::Srv,
                        Binding::Table {
                            offset: 0,
                            index: 4,
                        },
                    ) => {
                        assert_eq!(a.count, (n == 5).then_some(3));
                        assert!(a.nonuniform && a.select_root_word(24, u32::MAX).is_err());
                        assert_eq!(a.select_root_word(24, 3).is_err(), n == 5);
                        (24, 0, u32::MAX, 7, 2, 6)
                    }
                    (Class::Srv, Binding::Heap { .. }) => (28, 0, 65535, 0, 0x0003_0005, 5),
                    (Class::Sampler, Binding::Heap { .. }) => (28, 16, 65535, 0, 0x0003_0005, 3),
                    (Class::Uav, Binding::Heap { .. }) => (32, 0, u32::MAX, 3, u32::MAX, 2),
                    _ => panic!("unexpected {a:?}"),
                };
                let p = RootIndex {
                    offset,
                    shift,
                    mask,
                    add,
                };
                assert_eq!(a.root_index, Some(p));
                assert!(p.has_source(&t.access));
                assert!(a.select_root_word(offset + 4, word).is_err());
                let selected = a.select_root_word(offset, word).unwrap();
                assert_eq!(selected.root_index, None);
                assert_eq!(
                    selected.descriptor_range(index + 1).unwrap(),
                    index..index + 1
                );
                assert!(selected.descriptor_range(index).is_err());
                assert_eq!(
                    (selected.index_value, selected.nonuniform, selected.flags),
                    (a.index_value, a.nonuniform, a.flags)
                );
                if matches!(a.binding, Binding::Table { .. }) {
                    assert_eq!((selected.register, selected.space), (9, 4));
                } else {
                    assert_eq!((selected.register, selected.space), (u32::MAX, u32::MAX));
                }
            }
        }
    }
}

#[test]
fn gpu_cbvs_short_roots_and_invisible_parameters_cannot_prove_a_word() {
    let mut desc = signature(u32::MAX).desc().clone();
    for kind in [
        Param::Descriptor(
            RootDescriptorKind::Cbv,
            RootDescriptor {
                shader_register: 3,
                register_space: 2,
                flags: 0,
            },
        ),
        Param::DescriptorTable(vec![slots(Class::Cbv, 2, 3, 1, 0)]),
    ] {
        desc.parameters[1].kind = kind;
        let rs = RootSignature::new_deferred(desc.clone());
        let t = translated(DXIL, &rs).unwrap();
        assert!(t.access.iter().all(|a| a.root_index.is_none()));
    }
    desc.parameters[1].kind = Param::Constants {
        shader_register: 3,
        register_space: 2,
        num_32bit_values: 4,
    };
    let short = translated(DXIL, &RootSignature::new_deferred(desc))
        .err()
        .unwrap();
    assert!(short.to_string().contains("inline CBV"), "{short}");
    let mut desc = signature(u32::MAX).desc().clone();
    desc.parameters[1].visibility = 5;
    assert!(translated(DXIL, &RootSignature::new_deferred(desc)).is_err());
}

// Replace only the texture selector of the imported fixture. This lets us
// exercise otherwise legal operation orders DXC would canonicalize away.
fn expression(ops: &[(u32, u32, bool)]) -> ResourceAccess {
    use ir::{Data, Inst, Op, Value, UINT};
    let mut shader = imported(DXIL);
    let code = &mut shader.blocks[0].code;
    let mut at = code
        .iter()
        .position(|i| matches!(i.op, Op::Dx { opcode: 218, .. }))
        .unwrap();
    let mask = code[at].args[0];
    let mut id = code.iter().find(|i| i.result == Some(mask)).unwrap().args[0];
    for &(op, bits, reverse) in ops {
        let constant = shader.values.len();
        shader.values.push(Value {
            ty: UINT,
            data: Data::Bits(bits.into()),
        });
        let args = if reverse {
            vec![constant, id]
        } else {
            vec![id, constant]
        };
        id = shader.values.len();
        shader.values.push(Value {
            ty: UINT,
            data: Data::Result,
        });
        code.insert(
            at,
            Inst {
                loc: code[at].loc,
                result: Some(id),
                op: Op::Binary { code: op, flags: 0 },
                args,
            },
        );
        at += 1;
    }
    code[at].args[0] = id;
    let rs = signature(u32::MAX);
    verify::check(&shader, Some(&rs))
        .unwrap()
        .access
        .into_iter()
        .find(|a| matches!(a.kind, ResourceKind::Texture2d { .. }))
        .unwrap()
}

#[test]
fn a_shifted_mask_and_wrapping_suffix_keep_dxil_operation_order() {
    let a = expression(&[
        (8, 5, false),
        (10, 0x1f0f_f0f0, true),
        (8, 3, false),
        (1, 19, false),
        (0, u32::MAX, true),
    ]);
    for word in [0, 1, 0x0800_0100, 0x7fff_ffff, 0x8000_0000, u32::MAX] {
        let selected = a.select_root_word(28, word).unwrap();
        let expected = (((word >> 5) & 0x1f0f_f0f0) >> 3)
            .wrapping_sub(19)
            .wrapping_add(u32::MAX);
        assert_eq!(selected.binding, Binding::Heap { index: expected });
    }
    for ops in [
        &[(0, 1, false), (10, 255, false)][..], // Carry into the mask.
        &[(1, 1, false), (8, 16, false)],       // Borrow across the shift.
        &[(1, 7, true)],                        // Constant minus word.
        &[(9, 16, false)],                      // Arithmetic right shift.
        &[(8, 16, false), (8, 16, false)],      // No representable shift.
    ] {
        assert!(expression(ops).root_index.is_none(), "{ops:?}");
    }
}
