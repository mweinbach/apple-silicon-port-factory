//! Small in-memory modules exercise the public path without a shader compiler,
//! a Metal device, external corpus files or a second copy of SPIR-V tools.
use super::*;

fn op(words: &mut Vec<u32>, op: Op, args: &[u32]) {
    words.push(((args.len() as u32 + 1) << 16) | op as u32);
    words.extend(args);
}

fn prefix(model: Model, globals: &[u32]) -> Vec<u32> {
    let mut w = vec![0x0723_0203, 0x10400, 0, 64, 0];
    op(
        &mut w,
        Op::Capability,
        &[spirv::Capability::RayTracingKHR as u32],
    );
    let ext: Vec<_> = b"SPV_KHR_ray_tracing\0"
        .chunks_exact(4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .collect();
    op(&mut w, Op::Extension, &ext);
    op(&mut w, Op::MemoryModel, &[0, 1]);
    let mut entry = vec![model as u32, 10, u32::from_le_bytes(*b"main"), 0];
    entry.extend(globals);
    op(&mut w, Op::EntryPoint, &entry);
    w
}

// Incoming += 1 when SpecId 17 equals 1, otherwise incoming -= 1.
fn miss() -> Vec<u32> {
    use Op::*;
    let mut w = prefix(MissKHR, &[8]);
    for (o, a) in [
        (Decorate, &[6, spirv::Decoration::SpecId as u32, 17][..]),
        (TypeVoid, &[1]),
        (TypeFunction, &[2, 1]),
        (TypeInt, &[3, 32, 0]),
        (TypeBool, &[4]),
        (TypePointer, &[5, Sc::IncomingRayPayloadKHR as u32, 3]),
        (SpecConstant, &[3, 6, 7]),
        (Constant, &[3, 7, 1]),
        (Variable, &[5, 8, Sc::IncomingRayPayloadKHR as u32]),
        (Function, &[1, 10, 0, 2]),
        (Label, &[11]),
        (Load, &[3, 12, 8]),
        (IEqual, &[4, 13, 6, 7]),
        (SelectionMerge, &[16, 0]),
        (BranchConditional, &[13, 14, 15]),
        (Label, &[14]),
        (IAdd, &[3, 17, 12, 7]),
        (Branch, &[16]),
        (Label, &[15]),
        (ISub, &[3, 18, 12, 7]),
        (Branch, &[16]),
        (Label, &[16]),
        (Phi, &[3, 19, 17, 14, 18, 15]),
        (Store, &[8, 19]),
        (Return, &[]),
        (FunctionEnd, &[]),
    ] {
        op(&mut w, o, a);
    }
    w
}

fn stage(words: &[u32]) -> Stage<'_> {
    Stage {
        words,
        model: Some(MissKHR),
        entry: "main",
        specialization: &[],
    }
}

fn replace(w: &[u32], old: Op, new: Op, args: &[u32]) -> Vec<u32> {
    let mut out = w[..5].to_vec();
    let mut changed = false;
    for i in super::super::super::instructions(w).unwrap() {
        if !changed && i.op == Some(old) {
            op(&mut out, new, args);
            changed = true;
        } else {
            out.extend(i.words);
        }
    }
    assert!(changed);
    out
}

#[test]
fn identity_covers_effective_specialization_and_the_exact_host_plan() {
    let w = miss();
    let t = translate(&[stage(&w)]).unwrap();
    let plan = Interface::decode(&t.interface, &t.functions).unwrap();
    assert_eq!(plan.schema, SCHEMA);
    assert!(plan.groups.is_none());
    assert_eq!(plan.stages[0].incoming, Some(Layout::U32));
    assert_eq!(plan.stages[0].specialization[&17], 7);
    assert_eq!(t.functions[0].kind, FunctionKind::Kernel);
    assert!(t.msl.contains(&t.functions[0].name));
    let same = translate(&[Stage {
        specialization: &[(17, 7)],
        ..stage(&w)
    }])
    .unwrap();
    let different = translate(&[Stage {
        specialization: &[(17, 1)],
        ..stage(&w)
    }])
    .unwrap();
    assert_eq!(t.functions, same.functions);
    assert_ne!(t.functions, different.functions);
    assert!(Interface::decode(&t.interface, &different.functions).is_err());
    assert!(Interface::decode(&t.interface, &[]).is_err());
    let mut wrong = t.functions.clone();
    wrong[0].kind = FunctionKind::Visible;
    assert!(Interface::decode(&t.interface, &wrong).is_err());
    for field in ["argument_words", "wire", "groups", "schema", "stages"] {
        let mut json = t.interface.clone();
        json.as_object_mut().unwrap().remove(field);
        assert!(Interface::decode(&json, &t.functions).is_err(), "{field}");
    }
    for spec in [&[(18, 1)][..], &[(17, 7), (17, 7)]] {
        assert!(translate(&[Stage {
            specialization: spec,
            ..stage(&w)
        }])
        .is_err());
    }
}

#[test]
fn rejects_truncation_wrong_entry_and_malformed_types_or_opcodes() {
    use Op::*;
    let w = miss();
    assert!(translate(&[]).is_err());
    for len in 0..w.len() {
        assert!(
            translate(&[stage(&w[..len])]).is_err(),
            "truncated at {len}"
        );
    }
    for model in [None, Some(RayGenerationKHR), Some(Vertex)] {
        assert!(translate(&[Stage { model, ..stage(&w) }]).is_err());
    }
    assert!(translate(&[Stage {
        entry: "other",
        ..stage(&w)
    }])
    .is_err());
    for (old, new, a) in [
        (TypeInt, TypeInt, &[3, 16, 0][..]),
        (TypeInt, TypeInt, &[4, 32, 0]), // duplicate ID
        (TypeInt, TypeInt, &[64, 32, 0]),
        (IAdd, BitReverse, &[3, 17, 12]), // no such lowering
        (IAdd, IAdd, &[3, 17, 13, 7]),    // boolean used for arithmetic
        (Load, Load, &[3, 12, 8, 1]),     // volatile external access is unsupported
        (MemoryModel, MemoryModel, &[0, 3]),
        (
            EntryPoint,
            EntryPoint,
            &[MissKHR as u32, 10, u32::from_le_bytes(*b"main"), 0],
        ),
        (Capability, Capability, &[1]),
        (Return, TerminateRayKHR, &[]),
        (Store, Store, &[8, 13]),
        (Store, Store, &[8]),
        (Store, Variable, &[5, 20, Sc::IncomingRayPayloadKHR as u32]),
    ] {
        assert!(
            translate(&[stage(&replace(&w, old, new, a))]).is_err(),
            "{new:?} {a:?}"
        );
    }
}

#[test]
fn rejects_invalid_control_flow_before_emission() {
    use Op::*;
    let w = miss();
    for (old, new, a) in [
        (Phi, Phi, &[3, 19, 17, 14][..]),     // missing edge
        (Phi, Phi, &[3, 19, 17, 14, 18, 14]), // repeated edge
        (Phi, Phi, &[3, 19, 17, 15, 18, 14]), // definitions from opposite edges
        (Store, Store, &[8, 17]),             // not dominated
        (Load, IAdd, &[3, 12, 12, 7]),        // self reference
        (SelectionMerge, SelectionMerge, &[63, 0]),
        (Branch, Branch, &[11]),
        (Branch, Branch, &[63]),
        (BranchConditional, BranchConditional, &[12, 14, 15]),
        (Return, ReturnValue, &[19]),
        (Store, FunctionCall, &[1, 20, 10]), // recursive entry
    ] {
        assert!(
            translate(&[stage(&replace(&w, old, new, a))]).is_err(),
            "{new:?} {a:?}"
        );
    }
}

#[test]
fn refuses_group_roles_and_indices_that_cannot_link() {
    let m = miss();
    let mut r = prefix(RayGenerationKHR, &[]);
    for (o, a) in [
        (Op::TypeVoid, &[1][..]),
        (Op::TypeFunction, &[2, 1]),
        (Op::Function, &[1, 10, 0, 2]),
        (Op::Label, &[11]),
        (Op::Return, &[]),
        (Op::FunctionEnd, &[]),
    ] {
        op(&mut r, o, a);
    }
    let ray = Stage {
        model: Some(RayGenerationKHR),
        ..stage(&r)
    };
    let miss = stage(&m);
    let t = translate(&[ray]).unwrap();
    assert!(Interface::decode(&t.interface, &t.functions)
        .unwrap()
        .groups
        .is_some());
    assert!(translate(&[miss, ray]).is_err());
    assert!(translate(&[ray, ray]).is_err());
    let explicit = Groups {
        miss: vec![1, 1],
        hit: vec![HitGroup::default()],
        callable: vec![],
    };
    // No call in this entry can consume even the explicitly supplied records.
    assert!(translate_groups(&[ray, miss], &explicit).is_err());
    let mut request = super::super::Group {
        label: "self-contained ray".into(),
        stages: vec![super::super::Input {
            sha256: "0".repeat(64),
            model: Some(RayGenerationKHR as u32),
            entry: ray.entry.into(),
            specialization: vec![],
        }],
        ray_groups: None,
    };
    request
        .check_ray_interface(&t.interface, &t.functions)
        .unwrap();
    request.ray_groups = Some(explicit);
    assert!(request
        .check_ray_interface(&t.interface, &t.functions)
        .is_err());
    for incomplete in ["{}", r#"{"closest":null,"any":null}"#] {
        assert!(serde_json::from_str::<HitGroup>(incomplete).is_err());
    }
    for groups in [
        Groups::default(), // unreferenced module
        Groups {
            miss: vec![2],
            ..Default::default()
        },
        Groups {
            callable: vec![1],
            ..Default::default()
        },
        Groups {
            hit: vec![HitGroup::default()],
            ..Default::default()
        },
        Groups {
            hit: vec![HitGroup {
                any: Some(1),
                ..Default::default()
            }],
            ..Default::default()
        },
    ] {
        assert!(translate_groups(&[ray, miss], &groups).is_err());
    }
}

#[test]
fn row_major_column_and_runtime_tail_keep_their_real_byte_extents() {
    let matrix = Layout::Matrix {
        count: 4,
        stride: 4,
        column: Box::new(Layout::Vector {
            count: 3,
            stride: 32,
            element: Box::new(Layout::F32),
        }),
    };
    assert_eq!(matrix.bytes().unwrap(), 80);
    let (x, col) = matrix.child(3).unwrap();
    assert_eq!(x + col.child(2).unwrap().0, 76);
    let tail = Layout::Array {
        count: 0,
        stride: 12,
        element: Box::new(Layout::Vector {
            count: 3,
            stride: 4,
            element: Box::new(Layout::F32),
        }),
    };
    assert_eq!(tail.child(3).unwrap().0, 36);
    assert!(tail.child(u32::MAX).is_err());
    let block = Layout::Struct {
        members: vec![(0, matrix), (96, tail)],
    };
    assert_eq!(block.bytes().unwrap(), 96);
}

#[test]
fn depth_defaults_to_eight_and_specializes_cleanly() {
    assert_eq!(MAX_DEPTH, 8);
    assert_eq!(MAX_EXTENDED_DEPTH, 8);

    let m = miss();
    let mut r = prefix(RayGenerationKHR, &[]);
    for (o, a) in [
        (Op::TypeVoid, &[1][..]),
        (Op::TypeFunction, &[2, 1]),
        (Op::Function, &[1, 10, 0, 2]),
        (Op::Label, &[11]),
        (Op::Return, &[]),
        (Op::FunctionEnd, &[]),
    ] {
        op(&mut r, o, a);
    }
    let miss_s = stage(&m);
    let ray_s = Stage {
        model: Some(RayGenerationKHR),
        ..stage(&r)
    };
    let groups = Groups::default();

    let t8 = translate(&[miss_s]).unwrap();
    let t3 = translate_with_depth(&[miss_s], 3).unwrap();
    assert_eq!(t8.interface["wire"]["max_nested_shader_calls"], 8);
    assert_eq!(t3.interface["wire"]["max_nested_shader_calls"], 3);
    assert_eq!(t8.functions, translate_with_depth(&[miss_s], 8).unwrap().functions);
    assert_ne!(t8.functions, t3.functions);

    Interface::decode(&t8.interface, &t8.functions).unwrap();
    Interface::decode_with_depth(&t3.interface, &t3.functions, 3).unwrap();
    assert!(Interface::decode(&t3.interface, &t3.functions).is_err());
    assert!(Interface::decode_with_depth(&t8.interface, &t8.functions, 3).is_err());

    let g8 = translate_groups(&[ray_s], &groups).unwrap();
    let g3 = translate_groups_with_depth(&[ray_s], &groups, 3).unwrap();
    assert_eq!(g8.interface["wire"]["max_nested_shader_calls"], 8);
    assert_eq!(g3.interface["wire"]["max_nested_shader_calls"], 3);
    assert_ne!(g8.functions, g3.functions);

    assert!(translate_with_depth(&[miss_s], MAX_EXTENDED_DEPTH + 1).is_err());
    assert!(translate_groups_with_depth(&[ray_s], &groups, MAX_EXTENDED_DEPTH + 1).is_err());
}
