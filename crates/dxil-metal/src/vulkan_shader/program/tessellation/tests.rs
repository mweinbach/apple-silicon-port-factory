//! Authored binary fixtures. These exercise the normal CPU test path without
//! external downloads, a GPU, a source compiler or an offline toolchain.
use super::*;
use spirv::{BuiltIn as B, Capability, Decoration as D, ExecutionMode as M, Op, StorageClass as S};
use Model::{TessellationControl as C, TessellationEvaluation as E};

const SIZE: (M, Option<u32>) = (M::OutputVertices, Some(3));
const DOMAIN: (M, Option<u32>) = (M::Triangles, None);
const SPACING: (M, Option<u32>) = (M::SpacingEqual, None);
const ORDER: (M, Option<u32>) = (M::VertexOrderCcw, None);

fn module(model: Model, modes: &[(M, Option<u32>)], location: u32) -> Vec<u32> {
    let mut w = vec![0x07230203, 0x10000, 0, 32, 0];
    let mut emit = |op: Op, a: &[u32]| {
        w.push(((a.len() + 1) as u32) << 16 | op as u32);
        w.extend_from_slice(a);
    };
    let control = model == C;
    let out = S::Output as u32;
    emit(Op::Capability, &[Capability::Tessellation as u32]);
    emit(Op::MemoryModel, &[0, 1]);
    let mut entry = vec![model as u32, 1, u32::from_le_bytes(*b"tess"), 0, 15, 16];
    if control {
        entry.push(17);
    }
    emit(Op::EntryPoint, &entry);
    for (m, n) in modes {
        let mut args = vec![1, *m as u32];
        args.extend(n);
        emit(Op::ExecutionMode, &args);
    }
    emit(Op::Decorate, &[15, D::Patch as u32]);
    emit(Op::Decorate, &[15, D::Location as u32, location]);
    if control {
        emit(Op::Decorate, &[6, D::SpecId as u32, 9]);
        for (id, b) in [(16, B::TessLevelOuter), (17, B::TessLevelInner)] {
            emit(Op::Decorate, &[id, D::Patch as u32]);
            emit(Op::Decorate, &[id, D::BuiltIn as u32, b as u32]);
        }
    } else {
        emit(Op::Decorate, &[16, D::BuiltIn as u32, B::Position as u32]);
    }
    emit(Op::TypeVoid, &[2]);
    emit(Op::TypeFunction, &[3, 2]);
    emit(Op::TypeFloat, &[4, 32]);
    let storage = if control { out } else { S::Input as u32 };
    emit(Op::TypePointer, &[5, storage, 4]);
    emit(Op::Variable, &[5, 15, storage]);
    if control {
        emit(Op::SpecConstant, &[4, 6, 2f32.to_bits()]);
        emit(Op::TypeInt, &[7, 32, 0]);
        for (id, n) in [(8, 4), (9, 2)] {
            emit(Op::Constant, &[7, id, n]);
            emit(Op::TypeArray, &[id + 2, 4, id]);
            emit(Op::TypePointer, &[id + 4, out, id + 2]);
            emit(Op::Variable, &[id + 4, id + 8, out]);
        }
    } else {
        emit(Op::TypeVector, &[7, 4, 4]);
        emit(Op::TypePointer, &[8, out, 7]);
        emit(Op::Variable, &[8, 16, out]);
        emit(Op::Constant, &[4, 9, 1f32.to_bits()]);
    }
    emit(Op::Function, &[2, 1, 0, 3]);
    emit(Op::Label, &[18]);
    if control {
        emit(Op::CompositeConstruct, &[10, 19, 6, 6, 6, 6]);
        emit(Op::CompositeConstruct, &[11, 20, 6, 6]);
        emit(Op::Store, &[15, 6]);
        emit(Op::Store, &[16, 19]);
        emit(Op::Store, &[17, 20]);
    } else {
        emit(Op::Load, &[4, 19, 15]);
        emit(Op::CompositeConstruct, &[7, 20, 19, 19, 19, 9]);
        emit(Op::Store, &[16, 20]);
    }
    emit(Op::Return, &[]);
    emit(Op::FunctionEnd, &[]);
    w
}

fn stage(model: Model, words: &[u32]) -> Stage<'_> {
    Stage {
        model: Some(model),
        words,
        entry: "tess",
        specialization: &[],
    }
}

#[test]
fn separate_and_paired_interfaces_agree() {
    let c = module(C, &[SIZE], 2);
    let e = module(E, &[DOMAIN, ORDER, SPACING], 2);
    let (c, e) = (stage(C, &c), stage(E, &e));
    let control = translate(&[c]).unwrap();
    let evaluation = translate(&[e]).unwrap();
    let pair = translate(&[c, e]).unwrap();
    assert_eq!(control.functions[0].kind, FunctionKind::Kernel);
    assert_eq!(
        evaluation.functions.iter().map(|f| f.kind).collect::<Vec<_>>(),
        [FunctionKind::Object, FunctionKind::Mesh]
    );
    assert!(!evaluation.msl.contains("[[patch("));
    assert!(!evaluation.msl.contains("kernel void"));
    assert_eq!(
        pair.functions,
        [
            control.functions[0].clone(),
            evaluation.functions[0].clone(),
            evaluation.functions[1].clone()
        ]
    );
    let a = Interface::parse(&control.interface).unwrap();
    let b = Interface::parse(&evaluation.interface).unwrap();
    assert!(a.draw(2, 4).is_err() && b.draw(2, 4).is_err());
    let joined = Interface::pair(&a, &b).unwrap();
    assert_eq!(serde_json::to_value(&joined).unwrap(), pair.interface);
    let d = joined.draw(2, 4).unwrap();
    assert_eq!(d.state, [4, 3, 1, 5, 3, u32::from(d.order == Order::Cw), 0, 0]);
    assert_eq!(
        (d.vertex_bytes, d.patch_bytes, d.factor_bytes),
        (128, 256, 16)
    );
    assert_eq!(d.threads_per_patch, 1);
    for (n, p) in [(0, 1), (1, 0), (1, 33), (u32::MAX, 32)] {
        assert!(joined.draw(n, p).is_err());
    }
    let mut stale = pair.interface.clone();
    stale["abi"]["max_level"] = 63.into();
    assert!(Interface::parse(&stale).is_err());
    let mut stale = pair.interface;
    stale["control"]["threads_per_patch"] = 2.into();
    assert!(Interface::parse(&stale).is_err());
}

#[test]
fn specialize_before_import_and_bind_identity() {
    let c = module(C, &[SIZE], 2);
    let mut s = stage(C, &c);
    let default = translate(&[s]).unwrap();
    assert_eq!(
        default.interface["control"]["specialization"]["9"],
        2f32.to_bits()
    );
    s.specialization = &[(9, 0x4040_0000)];
    let changed = translate(&[s]).unwrap();
    assert_eq!(
        changed.interface["control"]["specialization"]["9"],
        3f32.to_bits()
    );
    assert_ne!(default.functions, changed.functions);
    assert_ne!(default.msl, changed.msl);
    for specialization in [&[(9, 0), (9, 1)][..], &[(10, 0)]] {
        assert!(matches!(
            translate(&[Stage {
                specialization,
                ..s
            }]),
            Err(Failure::Invalid(_))
        ));
    }
}

#[test]
fn pipeline_modes_can_come_from_either_stage() {
    let c = module(C, &[DOMAIN, ORDER], 2);
    let e = module(E, &[SIZE, SPACING], 2);
    let (c, e) = (stage(C, &c), stage(E, &e));
    assert!(translate(&[c]).is_err() && translate(&[e]).is_err());
    let t = translate(&[c, e]).unwrap();
    let d = Interface::parse(&t.interface).unwrap().draw(2, 1).unwrap();
    assert_eq!(
        (d.domain, d.order, d.state[1]),
        (Domain::Triangle, Order::Ccw, 3)
    );
}

#[test]
fn reject_missing_conflicting_and_unsupported_interfaces() {
    let c = module(C, &[SIZE, DOMAIN], 2);
    let e = module(E, &[ORDER, SPACING, DOMAIN], 2);
    let (c, e) = (stage(C, &c), stage(E, &e));
    for bad in [
        &[][..],
        &[e, c],
        &[c, c],
        &[c, e, e],
        &[stage(E, c.words)],
        &[Stage {
            entry: "other",
            ..c
        }],
    ] {
        assert!(translate(bad).is_err());
    }
    for bad in [
        module(E, &[ORDER, SPACING, (M::Quads, None)], 2),
        module(E, &[ORDER, SPACING, (M::OutputVertices, Some(4))], 2),
        module(E, &[ORDER, SPACING, DOMAIN], 3),
        module(E, &[ORDER, DOMAIN], 2),
        module(
            E,
            &[ORDER, SPACING, DOMAIN, (M::OriginLowerLeft, None)],
            2,
        ),
        module(
            E,
            &[
                ORDER,
                (M::SpacingFractionalEven, None),
                (M::SpacingFractionalOdd, None),
                DOMAIN,
            ],
            2,
        ),
    ] {
        assert!(translate(&[c, stage(E, &bad)]).is_err());
    }
}

#[test]
fn reject_malformed_source_even_when_the_entry_name_matches() {
    let valid = module(E, &[DOMAIN, ORDER, SPACING], 2);
    for end in 0..valid.len() {
        assert!(translate(&[stage(E, &valid[..end])]).is_err());
    }
    let change = |op: Op, offset: usize, x: u32| {
        let mut w = valid.clone();
        let mut i = 5;
        while w[i] & 0xffff != op as u32 {
            i += (w[i] >> 16) as usize;
        }
        w[i + offset] = x;
        w
    };
    for bad in [
        change(Op::Load, 2, 1),   // duplicate result
        change(Op::Load, 3, 31),  // undefined pointer
        change(Op::Load, 1, 7),   // wrong type for the load
        change(Op::Store, 2, 19), // scalar value through a vector pointer
        change(Op::MemoryModel, 2, 3),
        change(Op::EntryPoint, 2, 19), // non-function
        change(Op::Decorate, 2, D::Centroid as u32),
        change(Op::Store, 0, (3 << 16) | Op::CopyMemory as u32),
        change(Op::Return, 0, 0),
    ] {
        assert!(
            translate(&[stage(E, &bad)]).is_err(),
            "unexpected acceptance {bad:?}"
        );
    }
}

#[test]
fn spacing_isoline_point_mode_and_storage_resources_translate() {
    let c = module(C, &[SIZE], 2);
    let e_eq = module(E, &[DOMAIN, ORDER, SPACING], 2);
    let e_even = module(E, &[DOMAIN, ORDER, (M::SpacingFractionalEven, None)], 2);
    let e_odd = module(E, &[DOMAIN, ORDER, (M::SpacingFractionalOdd, None)], 2);
    let e_pt = module(E, &[DOMAIN, ORDER, SPACING, (M::PointMode, None)], 2);

    let eq = translate(&[stage(C, &c), stage(E, &e_eq)]).unwrap();
    let eq_modes = eq.interface["evaluation"]["modes"].as_object().unwrap();
    assert!(!eq_modes.contains_key("spacing"));
    assert!(!eq_modes.contains_key("point_mode"));
    assert!(eq.interface["evaluation"]["modes"]["equal_spacing"] == true);

    let even = translate(&[stage(C, &c), stage(E, &e_even)]).unwrap();
    let odd = translate(&[stage(C, &c), stage(E, &e_odd)]).unwrap();
    assert_eq!(
        Interface::parse(&even.interface)
            .unwrap()
            .draw(1, 3)
            .unwrap()
            .spacing,
        Spacing::FractionalEven
    );
    assert_eq!(
        Interface::parse(&odd.interface)
            .unwrap()
            .draw(1, 3)
            .unwrap()
            .spacing,
        Spacing::FractionalOdd
    );
    assert_ne!(eq.functions, even.functions);
    assert_ne!(even.functions, odd.functions);

    let pt = translate(&[stage(C, &c), stage(E, &e_pt)]).unwrap();
    let pt_draw = Interface::parse(&pt.interface).unwrap().draw(1, 3).unwrap();
    assert!(pt_draw.point_mode);
    let pt_cs = translate_evaluation_compute(&[stage(C, &c), stage(E, &e_pt)]).unwrap();
    assert_eq!(
        pt_cs.functions.iter().map(|f| f.kind).collect::<Vec<_>>(),
        vec![FunctionKind::Kernel, FunctionKind::Vertex]
    );
    assert!(pt_cs.msl.contains("[[point_size]]"));

    // Isolines: TCS omits TessLevelInner, TES omits winding order (defaults to Ccw).
    let mut c_iso = vec![0x0723_0203, 0x10000, 0, 32, 0];
    let mut emit_c = |op: Op, a: &[u32]| {
        c_iso.push(((a.len() + 1) as u32) << 16 | op as u32);
        c_iso.extend_from_slice(a);
    };
    emit_c(Op::Capability, &[Capability::Tessellation as u32]);
    emit_c(Op::MemoryModel, &[0, 1]);
    emit_c(
        Op::EntryPoint,
        &[C as u32, 1, u32::from_le_bytes(*b"tess"), 0, 15, 16],
    );
    emit_c(Op::ExecutionMode, &[1, M::OutputVertices as u32, 2]);
    emit_c(Op::Decorate, &[15, D::Patch as u32]);
    emit_c(Op::Decorate, &[15, D::Location as u32, 2]);
    emit_c(Op::Decorate, &[16, D::Patch as u32]);
    emit_c(Op::Decorate, &[16, D::BuiltIn as u32, B::TessLevelOuter as u32]);
    emit_c(Op::TypeVoid, &[2]);
    emit_c(Op::TypeFunction, &[3, 2]);
    emit_c(Op::TypeFloat, &[4, 32]);
    emit_c(Op::TypeInt, &[7, 32, 0]);
    emit_c(Op::Constant, &[7, 8, 4]);
    emit_c(Op::Constant, &[4, 6, 2f32.to_bits()]);
    emit_c(Op::TypeArray, &[10, 4, 8]);
    emit_c(Op::TypePointer, &[5, S::Output as u32, 4]);
    emit_c(Op::TypePointer, &[12, S::Output as u32, 10]);
    emit_c(Op::Variable, &[5, 15, S::Output as u32]);
    emit_c(Op::Variable, &[12, 16, S::Output as u32]);
    emit_c(Op::Function, &[2, 1, 0, 3]);
    emit_c(Op::Label, &[18]);
    emit_c(Op::CompositeConstruct, &[10, 19, 6, 6, 6, 6]);
    emit_c(Op::Store, &[15, 6]);
    emit_c(Op::Store, &[16, 19]);
    emit_c(Op::Return, &[]);
    emit_c(Op::FunctionEnd, &[]);

    let e_iso = module(E, &[(M::Isolines, None), SPACING], 2);
    let iso = translate(&[stage(C, &c_iso), stage(E, &e_iso)]).unwrap();
    assert_eq!(
        iso.functions.iter().map(|f| f.kind).collect::<Vec<_>>(),
        vec![FunctionKind::Kernel, FunctionKind::Object, FunctionKind::Mesh]
    );
    let iso_draw = Interface::parse(&iso.interface)
        .unwrap()
        .draw(2, 2)
        .unwrap();
    assert_eq!((iso_draw.domain, iso_draw.order, iso_draw.factor_bytes), (Domain::Isoline, Order::Ccw, 8));

    #[cfg(all(feature = "metal", target_os = "macos"))]
    if let Some(dev) = objc2_metal::MTLCreateSystemDefaultDevice() {
        use objc2_metal::MTLDevice as _;
        // The fixed-function tessellator had neither isolines nor point mode.
        for t in [&iso, &pt, &even] {
            let src = objc2_foundation::NSString::from_str(&t.msl);
            let lib = dev.newLibraryWithSource_options_error(&src, None).unwrap();
            link(&dev, &lib, &t.functions, &t.interface).unwrap();
        }
    }

    // TCS StorageBuffer + AtomicIAdd and TES StorageImage2d (rgba8 writeonly).
    let mut c_st = vec![0x0723_0203, 0x10300, 0, 48, 0];
    let mut ec = |op: Op, a: &[u32]| {
        c_st.push(((a.len() + 1) as u32) << 16 | op as u32);
        c_st.extend_from_slice(a);
    };
    ec(Op::Capability, &[Capability::Tessellation as u32]);
    ec(Op::MemoryModel, &[0, 1]);
    ec(Op::EntryPoint, &[C as u32, 1, u32::from_le_bytes(*b"tess"), 0, 16, 17]);
    ec(Op::ExecutionMode, &[1, M::OutputVertices as u32, 3]);
    ec(Op::Decorate, &[16, D::Patch as u32]);
    ec(Op::Decorate, &[16, D::BuiltIn as u32, B::TessLevelOuter as u32]);
    ec(Op::Decorate, &[17, D::Patch as u32]);
    ec(Op::Decorate, &[17, D::BuiltIn as u32, B::TessLevelInner as u32]);
    ec(Op::Decorate, &[30, D::Block as u32]);
    ec(Op::MemberDecorate, &[30, 0, D::Offset as u32, 0]);
    ec(Op::Decorate, &[33, D::DescriptorSet as u32, 0]);
    ec(Op::Decorate, &[33, D::Binding as u32, 0]);
    ec(Op::TypeVoid, &[2]);
    ec(Op::TypeFunction, &[3, 2]);
    ec(Op::TypeFloat, &[4, 32]);
    ec(Op::TypeInt, &[7, 32, 0]);
    ec(Op::Constant, &[7, 8, 4]);
    ec(Op::Constant, &[7, 9, 2]);
    ec(Op::Constant, &[7, 34, 0]);
    ec(Op::Constant, &[7, 35, 1]);
    ec(Op::Constant, &[4, 6, 1f32.to_bits()]);
    ec(Op::TypeArray, &[10, 4, 8]);
    ec(Op::TypeArray, &[11, 4, 9]);
    ec(Op::TypePointer, &[12, S::Output as u32, 10]);
    ec(Op::TypePointer, &[13, S::Output as u32, 11]);
    ec(Op::TypeStruct, &[30, 7]);
    ec(Op::TypePointer, &[31, S::StorageBuffer as u32, 30]);
    ec(Op::TypePointer, &[32, S::StorageBuffer as u32, 7]);
    ec(Op::Variable, &[12, 16, S::Output as u32]);
    ec(Op::Variable, &[13, 17, S::Output as u32]);
    ec(Op::Variable, &[31, 33, S::StorageBuffer as u32]);
    ec(Op::Function, &[2, 1, 0, 3]);
    ec(Op::Label, &[18]);
    ec(Op::AccessChain, &[32, 36, 33, 34]);
    ec(Op::AtomicIAdd, &[7, 37, 36, 35, 34, 35]);
    ec(Op::CompositeConstruct, &[10, 19, 6, 6, 6, 6]);
    ec(Op::CompositeConstruct, &[11, 20, 6, 6]);
    ec(Op::Store, &[16, 19]);
    ec(Op::Store, &[17, 20]);
    ec(Op::Return, &[]);
    ec(Op::FunctionEnd, &[]);

    let mut e_st = vec![0x0723_0203, 0x10300, 0, 48, 0];
    let mut ee = |op: Op, a: &[u32]| {
        e_st.push(((a.len() + 1) as u32) << 16 | op as u32);
        e_st.extend_from_slice(a);
    };
    ee(Op::Capability, &[Capability::Tessellation as u32]);
    ee(Op::MemoryModel, &[0, 1]);
    ee(Op::EntryPoint, &[E as u32, 1, u32::from_le_bytes(*b"tess"), 0, 16]);
    ee(Op::ExecutionMode, &[1, M::Triangles as u32]);
    ee(Op::ExecutionMode, &[1, M::VertexOrderCcw as u32]);
    ee(Op::ExecutionMode, &[1, M::SpacingEqual as u32]);
    ee(Op::Decorate, &[16, D::BuiltIn as u32, B::Position as u32]);
    ee(Op::Decorate, &[32, D::DescriptorSet as u32, 0]);
    ee(Op::Decorate, &[32, D::Binding as u32, 1]);
    ee(Op::Decorate, &[32, D::NonReadable as u32]);
    ee(Op::TypeVoid, &[2]);
    ee(Op::TypeFunction, &[3, 2]);
    ee(Op::TypeFloat, &[4, 32]);
    ee(Op::TypeVector, &[7, 4, 4]);
    ee(Op::TypeInt, &[21, 32, 1]);
    ee(Op::TypeVector, &[22, 21, 2]);
    ee(Op::TypeImage, &[30, 4, 1, 0, 0, 0, 2, spirv::ImageFormat::Rgba8 as u32]);
    ee(Op::TypePointer, &[31, S::UniformConstant as u32, 30]);
    ee(Op::TypePointer, &[8, S::Output as u32, 7]);
    ee(Op::Constant, &[4, 9, 1f32.to_bits()]);
    ee(Op::ConstantComposite, &[7, 10, 9, 9, 9, 9]);
    ee(Op::Constant, &[21, 23, 0]);
    ee(Op::ConstantComposite, &[22, 24, 23, 23]);
    ee(Op::Variable, &[8, 16, S::Output as u32]);
    ee(Op::Variable, &[31, 32, S::UniformConstant as u32]);
    ee(Op::Function, &[2, 1, 0, 3]);
    ee(Op::Label, &[18]);
    ee(Op::Load, &[30, 33, 32]);
    ee(Op::ImageWrite, &[33, 24, 10]);
    ee(Op::Store, &[16, 10]);
    ee(Op::Return, &[]);
    ee(Op::FunctionEnd, &[]);

    let st = translate(&[stage(C, &c_st), stage(E, &e_st)]).unwrap();
    let st_iface = Interface::parse(&st.interface).unwrap();
    let c_res = &st_iface.control.unwrap().resources;
    let e_res = &st_iface.evaluation.unwrap().resources;
    assert_eq!(c_res.len(), 1);
    assert_eq!((c_res[0].kind, c_res[0].writable), (ResourceKind::Storage, true));
    assert_eq!(e_res.len(), 1);
    assert_eq!((e_res[0].kind, e_res[0].writable), (ResourceKind::StorageImage2d, true));
}
