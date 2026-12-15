use super::super::{decode, ir::*, stream, translate, verify, Error};
use crate::{
    bitcode, dxbc, CompileOptions, CompileRequest, RootSignature, RootSignatureDesc, ShaderStage,
    StageInfo,
};

const DIRECT: &[u8] = include_bytes!("../../../../d3d12-metal/tests/fixtures/mesh_direct.ms.dxil");

fn root() -> RootSignatureDesc {
    RootSignatureDesc::from_blob(DIRECT).unwrap()
}

fn imported_bytes(bytes: &[u8]) -> Shader {
    let c = dxbc::Container::parse(bytes).unwrap();
    let bits = bitcode::dxil_part_bitcode(c.part(dxbc::FOURCC_DXIL).unwrap()).unwrap();
    decode::import(&stream::module(bits).unwrap(), &c, c.program().unwrap()).unwrap()
}

const LANE_TILE: &[u8] = include_bytes!("../fixtures/lane_tile.dxil");

#[test]
fn export_complete_vertices_from_their_own_lanes() {
    use super::super::{translate_with_passes, Passes};
    let opts = CompileOptions::default();
    let req = CompileRequest::new(LANE_TILE, None, &opts).stage(ShaderStage::Mesh);
    let translate = |direct_mesh_export| {
        translate_with_passes(
            &req,
            Passes {
                direct_mesh_export,
                ..Passes::default()
            },
        )
        .unwrap()
    };
    let base = translate(false);
    let mut direct = translate(true);
    assert!(base.msl.contains("threadgroup uint pf_v["));
    assert!(direct
        .msl
        .contains("pf_out.set_vertex(local_index, vertex_out);"));
    assert!(direct.msl.contains("pf_out.set_primitive_count(2u);"));
    assert_eq!(direct.msl.matches("vertex_out.PFVertex_").count(), 6);
    assert!(!direct.msl.contains("threadgroup_barrier"));
    assert!(!direct.msl.contains("pf_v["));
    assert_eq!(
        direct.optimizations.pop().unwrap().pass,
        "direct_mesh_export"
    );
    direct.msl.clone_from(&base.msl);
    assert_eq!(direct, base);
}

#[test]
fn decline_incomplete_or_cross_lane_mesh_exports() {
    use super::direct::eligible;
    let fixture = || imported_bytes(LANE_TILE);
    let ir = fixture();
    assert!(eligible(&ir).is_some());
    let entry = &ir.blocks[0].code;
    let store = entry
        .iter()
        .position(|i| matches!(i.op, Op::Dx { opcode: 171, .. }))
        .unwrap();
    let count = entry
        .iter()
        .position(|i| matches!(i.op, Op::Dx { opcode: 168, .. }))
        .unwrap();
    let lane = entry[store].args[4];
    let zero = entry[store].args[1];
    for (index, arg, value) in [
        (store, 4, zero),
        (store, 1, lane),
        (count, 0, lane),
        (count, 1, lane),
        (count, 0, zero),
        (count, 1, zero),
    ] {
        let mut bad = fixture();
        bad.blocks[0].code[index].args[arg] = value;
        assert!(eligible(&bad).is_none());
    }
    let mut missing = fixture();
    let conditional = missing.blocks[0].code.remove(store);
    assert!(eligible(&missing).is_none());
    missing.blocks[1].code.push(conditional);
    assert!(eligible(&missing).is_none());
    let mut duplicate = fixture();
    let next = duplicate.blocks[0]
        .code
        .iter_mut()
        .skip(store + 1)
        .find(|i| matches!(i.op, Op::Dx { opcode: 171, .. }))
        .unwrap();
    next.args[2] = entry[store].args[2];
    assert!(eligible(&duplicate).is_none());
    let mut threads = fixture();
    threads.threads[0] *= 2;
    assert!(eligible(&threads).is_none());
    for other in [MS, GATHER, AS, DIRECT] {
        assert!(eligible(&imported_bytes(other)).is_none());
    }
}

#[test]
fn import_direct_mesh_with_a_stage_visible_root() {
    let mut desc = root();
    desc.parameters[0].visibility = 7;
    desc.flags |= 0x100; // deny amplification only
    let rs = RootSignature::new_deferred(desc.clone());
    let opts = CompileOptions {
        metal_function_name: Some("custom_mesh".into()),
        ..Default::default()
    };
    let t = translate(&CompileRequest::new(DIRECT, Some(&rs), &opts)).unwrap();
    assert_eq!(t.source_entry, "mainMSDirect");
    assert_eq!(t.reflection.function_name, "custom_mesh");
    assert_eq!(t.reflection.stage, ShaderStage::Mesh);
    assert_eq!(
        t.reflection.info,
        StageInfo::Mesh {
            threadgroup_size: [4, 1, 1],
            max_payload_size_in_bytes: 0,
            max_vertex_output_count: 4,
            max_primitive_output_count: 2,
            primitive_topology: 2,
        }
    );
    assert!(t.msl.contains("[[mesh]] void custom_mesh("));
    assert!(t.msl.contains("[[user(pf_color_0)]]"));
    assert!(t.msl.contains("pf_out.set_index("));
    assert!(t.msl.contains("pf_out.set_vertex("));
    for (flags, visibility) in [(0x200, 7), (0, 6)] {
        desc.flags = flags;
        desc.parameters[0].visibility = visibility;
        let denied = RootSignature::new_deferred(desc.clone());
        assert!(translate(&CompileRequest::new(DIRECT, Some(&denied), &opts)).is_err());
    }
}

#[test]
fn reject_conflicting_original_mesh_metadata() {
    let rs = RootSignature::new_deferred(root());
    for (chunk, relative) in [(*b"PSV0", 40), (*b"PSV0", 16), (*b"OSG1", 8 + 24)] {
        let table = dxbc::Container::parse(DIRECT).unwrap().part(chunk).unwrap();
        let i = table.as_ptr() as usize - DIRECT.as_ptr() as usize + relative;
        let mut bad = DIRECT.to_vec();
        bad[i] ^= 1;
        let err = translate(&CompileRequest::new(
            &bad,
            Some(&rs),
            &CompileOptions::default(),
        ))
        .unwrap_err();
        assert!(matches!(err, Error::Invalid(_)), "{err:?}");
        assert!(err.to_string().contains("disagrees"), "{err:?}");
    }
}

#[test]
fn mesh_stores_require_counts_and_checked_operands() {
    let rs = RootSignature::new_deferred(root());
    let reject = |ir: &Shader, expected: &str| match verify::check(ir, Some(&rs)) {
        Err(Error::Invalid(s)) if s.contains(expected) => (),
        Err(e) => panic!("expected {expected}, got {e:?}"),
        Ok(_) => panic!("accepted bad mesh operation: {expected}"),
    };
    let mut ir = imported_bytes(DIRECT);
    for b in &mut ir.blocks {
        b.code
            .retain(|i| !matches!(i.op, Op::Dx { opcode: 168, .. }));
    }
    reject(&ir, "must dominate");
    let mut ir = imported_bytes(DIRECT);
    let set = ir
        .blocks
        .iter()
        .flat_map(|b| &b.code)
        .find(|i| matches!(i.op, Op::Dx { opcode: 168, .. }))
        .unwrap();
    ir.values[set.args[0]].data = Data::Bits(5);
    reject(&ir, "exceeds declared range");
    let mut ir = imported_bytes(DIRECT);
    let store = ir
        .blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .find(|i| matches!(i.op, Op::Dx { opcode: 171, .. }))
        .unwrap();
    store.args.pop();
    reject(&ir, "expected dx.op.storeVertexOutput");
}

const AS: &[u8] = include_bytes!("../../../../d3d12-metal/tests/fixtures/mesh.as.dxil");
const MS: &[u8] = include_bytes!("../../../../d3d12-metal/tests/fixtures/mesh.ms.dxil");
const SCATTER: &[u8] =
    include_bytes!("../../../../d3d12-metal/tests/fixtures/mesh_scatter.as.dxil");
const GATHER: &[u8] = include_bytes!("../../../../d3d12-metal/tests/fixtures/mesh_gather.ms.dxil");
const SHADE: &[u8] = include_bytes!("../../../../d3d12-metal/tests/fixtures/mesh_shade.ps.dxil");
const UNBOUNDED: &[u8] =
    include_bytes!("../../../../d3d12-metal/tests/fixtures/mesh_unbounded.as.dxil");

#[test]
fn amplification_and_mesh_share_original_word_offsets() {
    let rs = RootSignature::new_deferred(root());
    let opts = CompileOptions::default();
    for (a, m, words) in [(AS, MS, 4), (SCATTER, GATHER, 5)] {
        let object = translate(&CompileRequest::new(a, Some(&rs), &opts)).unwrap();
        let mesh = translate(&CompileRequest::new(m, Some(&rs), &opts)).unwrap();
        assert_eq!(object.reflection.function_name, "port_object");
        assert_eq!(object.reflection.stage, ShaderStage::Amplification);
        assert!(object.msl.contains("[[object]] void port_object("));
        assert!(object
            .msl
            .contains("set_threadgroups_per_grid(pf_children)"));
        assert!(mesh.msl.contains("const object_data PFPayload&"));
        for stage in [&object, &mesh] {
            assert!(stage.msl.contains(&format!("uint words[{words}]")));
        }
    }
    crate::preflight_native_mesh(Some(SCATTER), GATHER, Some(SHADE)).unwrap();
    assert!(super::check_link(Some(AS), GATHER, Some(SHADE)).is_err());
    let mut desc = root();
    desc.flags |= 0x100;
    let rs = RootSignature::new_deferred(desc);
    let err = translate(&CompileRequest::new(AS, Some(&rs), &opts)).unwrap_err();
    assert!(
        err.to_string().contains("denies stage visibility 6"),
        "{err:?}"
    );
}

#[test]
fn decline_an_unproved_child_grid_including_a_wider_shared_store() {
    let rs = RootSignature::new_deferred(root());
    let err = translate(&CompileRequest::new(
        UNBOUNDED,
        Some(&rs),
        &CompileOptions::default(),
    ))
    .unwrap_err();
    assert!(
        matches!(err, Error::Unsupported(_)) && err.to_string().contains("2047"),
        "{err:?}"
    );

    let mut ir = imported_bytes(AS);
    let n = ir.values.len();
    ir.values.push(Value {
        ty: UINT,
        data: Data::Bits(1025),
    });
    let scalar = *ir.globals.iter().find(|(_, g)| g.words == 1).unwrap().0;
    let store = ir
        .blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .find(|i| {
            matches!(i.op, Op::Memory(super::super::memory::Access::Store)) && i.args[0] == scalar
        })
        .unwrap();
    store.args[1] = n;
    assert!(
        matches!(verify::check(&ir, Some(&rs)), Err(Error::Unsupported(s)) if s.contains("1025"))
    );
    ir.values[n].data = Data::Bits(1024);
    assert!(verify::check(&ir, Some(&rs)).is_ok());
}

#[test]
fn payload_aliases_are_read_only() {
    use super::super::memory::Access;
    let rs = RootSignature::new_deferred(root());
    let mut ir = imported_bytes(MS);
    let n = ir.values.len();
    ir.values.push(Value {
        ty: UINT,
        data: Data::Zero,
    });
    let (id, block) = ir
        .blocks
        .iter_mut()
        .enumerate()
        .find(|(_, b)| {
            b.code
                .iter()
                .any(|i| matches!(i.op, Op::Memory(Access::Load)))
        })
        .unwrap();
    let ptr = block
        .code
        .iter()
        .find(|i| matches!(i.op, Op::Memory(Access::Load)))
        .unwrap()
        .args[0];
    block.code.push(Inst {
        loc: Location {
            block: id,
            instruction: block.code.len(),
        },
        result: None,
        op: Op::Memory(Access::Store),
        args: vec![ptr, n],
    });
    assert!(
        matches!(verify::check(&ir, Some(&rs)), Err(Error::Invalid(s)) if s.contains("read-only"))
    );
}

#[test]
fn guarded_skipped_records_require_a_proven_zero_unsigned_count() {
    const ORIGINAL: &[u8] =
        include_bytes!("../../../../d3d12-metal/tests/fixtures/mesh_guard.ms.dxil");
    let rs = RootSignature::new_deferred(root());
    let opts = CompileOptions::default();
    let request = CompileRequest::new(ORIGINAL, Some(&rs), &opts);
    super::super::translate_unoptimized(&request).unwrap();
    translate(&request).unwrap();

    // A signed test could admit negative indices. An inclusive test admits
    // index zero. Neither implies an unobserved value on the skipped edge.
    for predicate in [40, 37] {
        let mut ir = imported_bytes(ORIGINAL);
        let test = ir
            .blocks
            .iter_mut()
            .flat_map(|b| &mut b.code)
            .find(|i| matches!(i.op, Op::Compare { predicate: 36, .. }))
            .unwrap();
        test.op = Op::Compare {
            predicate,
            flags: 0,
        };
        assert!(
            matches!(verify::check(&ir,Some(&rs)),Err(Error::Unsupported(e)) if e.contains("possibly live undef"))
        );
    }

    // Even a valid unsigned test cannot hide an undef when a skipped
    // record still contributes one or more output vertices.
    let mut ir = imported_bytes(ORIGINAL);
    let count = ir
        .blocks
        .iter()
        .flat_map(|b| &b.code)
        .find(|i| matches!(i.op, Op::Dx { opcode: 168, .. }))
        .unwrap()
        .args[0];
    let four = ir
        .values
        .iter()
        .enumerate()
        .find(|(n, v)| v.ty == UINT && ir.uint(*n) == Ok(4))
        .unwrap()
        .0;
    let phi = ir
        .blocks
        .iter_mut()
        .flat_map(|b| &mut b.code)
        .find(|i| i.result == Some(count))
        .unwrap();
    assert!(matches!(phi.op, Op::Phi(_)));
    phi.args.fill(four);
    assert!(
        matches!(verify::check(&ir,Some(&rs)),Err(Error::Unsupported(e)) if e.contains("possibly live undef"))
    );
}

#[test]
fn private_dispatch_accepts_trailing_lifetime_markers_only() {
    const PRIVATE: &[u8] =
        include_bytes!("../../../../d3d12-metal/tests/fixtures/mesh_private.as.dxil");
    let rs = RootSignature::new_deferred(root());
    let opts = CompileOptions::default();
    let t = translate(&CompileRequest::new(PRIVATE, Some(&rs), &opts)).unwrap();
    assert_eq!(
        t.reflection.info,
        StageInfo::Amplification {
            threadgroup_size: [8, 4, 1],
            max_payload_size_in_bytes: 20,
        }
    );
    let mut ir = imported_bytes(PRIVATE);
    let block = &mut ir.blocks[0];
    let store = block
        .code
        .iter()
        .position(|i| matches!(i.op, Op::Memory(super::super::memory::Access::Store)))
        .unwrap();
    let moved = block.code.remove(store);
    block.code.push(moved);
    assert!(
        matches!(verify::check(&ir,Some(&rs)),Err(Error::Unsupported(e)) if e.contains("must terminate"))
    );
}
