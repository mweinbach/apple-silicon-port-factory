use super::*;
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

fn stage(words: &[u32], model: Model) -> Stage<'_> {
    Stage {
        words,
        model: Some(model),
        entry: "main",
        specialization: &[],
    }
}

fn validate(words: &[u32]) {
    let Some(tool) = env::var_os("PORT_TEST_SPIRV_VAL") else {
        return;
    };
    let mut child = Command::new(tool)
        .args(["--target-env", "vulkan1.3", "-"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(
            &words
                .iter()
                .flat_map(|w| w.to_le_bytes())
                .collect::<Vec<_>>(),
        )
        .unwrap();
    assert!(child.wait().unwrap().success());
}

fn samples() -> Vec<(String, [String; 3])> {
    let mut paths = Vec::new();
    for lang in ["glsl", "slang"] {
        let dir = format!("gshader_to_mshader/{lang}/gshader_to_mshader");
        paths.push((
            lang.into(),
            [
                format!("{dir}_base.vert.spv"),
                format!("{dir}.geom.spv"),
                format!("{dir}_base.frag.spv"),
            ],
        ));
    }
    for name in ["gen_normals", "pass_sin_offset", "pass_through"] {
        paths.push((
            name.into(),
            [
                "shader_object/material_scene.vert.spv".into(),
                format!("shader_object/material_{name}.geom.spv"),
                "shader_object/material_normals.frag.spv".into(),
            ],
        ));
    }
    paths
}

fn read(root: &Path, file: &str) -> Vec<u32> {
    let bytes = fs::read(root.join(file)).unwrap();
    assert_eq!(bytes.len() % 4, 0);
    let words: Vec<_> = bytes
        .chunks_exact(4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .collect();
    validate(&words);
    words
}

fn external(mut visit: impl FnMut(&str, &[Stage<'_>])) {
    let root = PathBuf::from(
        env::var_os("PORT_TEST_VULKAN_SAMPLES").expect("Vulkan-Samples shaders directory"),
    );
    env::var_os("PORT_TEST_SPIRV_VAL").expect("Vulkan validator");
    for (name, files) in samples() {
        let [v, g, f] = files.map(|p| read(&root, &p));
        let stages = [
            stage(&v, Model::Vertex),
            stage(&g, Model::Geometry),
            stage(&f, Model::Fragment),
        ];
        visit(&name, &stages);
    }
}

#[test]
#[ignore = "requires external Vulkan-Samples and spirv-val"]
fn original_groups() {
    external(|name, stages| {
        for group in [&stages[1..2], &stages[1..], &stages[..2], stages] {
            let t = translate(group).unwrap_or_else(|e| panic!("{name} {}: {e}", group.len()));
            let i = Interface::read(&t.interface, &t.functions).unwrap();
            assert_eq!(
                i.renders(),
                group.last().unwrap().model == Some(Model::Fragment)
            );
            assert_eq!(i.modes.input, Input::Triangles);
            let material = i.modes.output == Output::TriangleStrip;
            let linked = group[0].model == Some(Model::Vertex);
            if material {
                let index = i
                    .stages
                    .iter()
                    .find(|s| s.stage == Source::Geometry)
                    .unwrap()
                    .outputs
                    .iter()
                    .find(|f| f.semantic == Semantic::Location(4))
                    .unwrap();
                assert_eq!(index.defined, !linked);
            }
            assert_eq!(t.msl, translate(group).unwrap().msl);
        }
    });
}

mod fixture;
use spirv::Op;

#[test]
fn layouts_specialization_and_link_identity() {
    let f = fixture::fragment(3);
    validate(&f);
    for output in [Output::Points, Output::LineStrip, Output::TriangleStrip] {
        let g = fixture::geometry(output, 10);
        validate(&g);
        let t = fixture::group(&g, &f).unwrap();
        let i = Interface::read(&t.interface, &t.functions).unwrap();
        assert_eq!(
            i.modes,
            Modes {
                input: Input::LinesAdjacency,
                output,
                invocations: 2,
                max_vertices: 10
            }
        );
        assert_eq!(i.stages[0].specialization, [(7, 19)]);
        assert_eq!(i.input.words, 4);
        assert_eq!(i.vertex.words, if output == Output::Points { 7 } else { 6 });
        let plan = i.plan(3).unwrap();
        assert_eq!(plan.threads, 6);
        assert_eq!(plan.bytes[0], 3 * 4 * 4 * 4);
        assert_eq!(plan.bytes[3], 6 * 24);
        plan.check_lengths(&plan.bytes, u64::MAX).unwrap();
        let mut short = plan.bytes.clone();
        short[2] -= 1;
        assert!(plan.check_lengths(&short, u64::MAX).is_err());
        assert!(plan.check_lengths(&plan.bytes, 8).is_err());
        assert!(i.plan(u32::MAX).is_err());
        assert!(i.plan(0).is_err());
        let default = translate(&[stage(&g, Model::Geometry), stage(&f, Model::Fragment)]).unwrap();
        assert_ne!(default.functions, t.functions);
        assert!(Interface::read(&default.interface, &t.functions).is_err());
        let mut bad = t.interface.clone();
        bad["input"]["words"] = 1.into();
        assert!(Interface::read(&bad, &t.functions).is_err());
        assert!(Interface::read(&t.interface, &t.functions[..1]).is_err());
        assert!(fixture::group(&g, &fixture::fragment(2)).is_err());
    }
}

fn instruction(words: &[u32], op: Op, n: usize) -> usize {
    let mut i = 5;
    let mut seen = 0;
    while i < words.len() {
        if words[i] & 65535 == op as u32 {
            if seen == n {
                return i;
            }
            seen += 1;
        }
        i += (words[i] >> 16) as usize;
    }
    panic!("missing {op:?}");
}

#[test]
fn refuses_stale_outputs_invalid_shapes_and_unrepresented_effects() {
    let g = fixture::geometry(Output::TriangleStrip, 10);
    let decline = |w: &[u32]| translate(&[stage(w, Model::Geometry)]).unwrap_err();
    let mut stale = g.clone();
    let i = instruction(&stale, Op::Store, 3);
    stale.drain(i..i + 3);
    validate(&stale);
    assert!(decline(&stale).to_string().contains("fresh write"));
    for (op, n, offset, value) in [
        (
            Op::ExecutionMode,
            0,
            2,
            spirv::ExecutionMode::Triangles as u32,
        ),
        (Op::ExecutionMode, 3, 3, 0),
        (Op::ExecutionMode, 2, 3, 257),
        (Op::EntryPoint, 0, 2, 99),
        (Op::EmitVertex, 0, 0, (1 << 16) | Op::Kill as u32),
        (Op::EmitVertex, 0, 0, 0),
        (Op::Decorate, 4, 2, spirv::Decoration::Component as u32),
        (Op::Decorate, 0, 3, spirv::BuiltIn::Layer as u32),
        (Op::Load, 0, 3, 99),
        (Op::Load, 0, 1, 4),
        (Op::AccessChain, 0, 1, 12),
        (Op::Variable, 0, 3, spirv::StorageClass::Output as u32),
        (Op::Load, 0, 2, 1),
        (Op::Store, 0, 1, 20),
        (Op::TypeFloat, 0, 2, 64),
    ] {
        let mut changed = g.clone();
        let i = instruction(&g, op, n);
        changed[i + offset] = value;
        decline(&changed);
    }
    for spec in [&[(8, 1)][..], &[(7, 1), (7, 2)]] {
        assert!(translate(&[Stage {
            specialization: spec,
            ..stage(&g, Model::Geometry)
        }])
        .is_err());
    }
    assert!(translate(&[Stage {
        entry: "other",
        ..stage(&g, Model::Geometry)
    }])
    .is_err());
    assert!(translate(&[stage(&g, Model::Vertex)]).is_err());
    assert!(translate(&[stage(&g, Model::Geometry); 2]).is_err());
    assert!(translate(&[]).is_err());
}

#[cfg(all(feature = "metal", target_os = "macos"))]
mod gpu;

#[test]
fn rejects_partial_writes_at_joins_and_volatile_access() {
    let mut g = fixture::geometry(Output::TriangleStrip, 10);
    let store = instruction(&g, Op::Store, 3);
    let mut conditional = Vec::new();
    fixture::op(&mut conditional, Op::SelectionMerge, &[89, 0]);
    fixture::op(&mut conditional, Op::BranchConditional, &[45, 88, 89]);
    fixture::op(&mut conditional, Op::Label, &[88]);
    conditional.extend_from_slice(&g[store..store + 3]);
    fixture::op(&mut conditional, Op::Branch, &[89]);
    fixture::op(&mut conditional, Op::Label, &[89]);
    g.splice(store..store + 3, conditional);
    validate(&g);
    let error = translate(&[stage(&g, Model::Geometry)]).unwrap_err();
    assert!(error.to_string().contains("fresh write"), "{error}");

    let mut g = fixture::geometry(Output::TriangleStrip, 10);
    let load = instruction(&g, Op::Load, 2);
    g[load] += 1 << 16;
    g.insert(load + 4, spirv::MemoryAccess::VOLATILE.bits());
    validate(&g);
    assert!(matches!(
        translate(&[stage(&g, Model::Geometry)]),
        Err(Failure::Unsupported(_))
    ));
}

#[test]
fn refuses_same_location_with_different_aggregate_shape() {
    use spirv::StorageClass as S;
    let g = fixture::geometry(Output::TriangleStrip, 10);
    // Change the fragment input from int to int[1]. Its only element still
    // occupies exactly the same word and location, but the types do not link.
    let mut f = fixture::fragment(3);
    let ptr = instruction(&f, Op::TypePointer, 0);
    f[ptr + 3] = 18;
    let mut declarations = Vec::new();
    fixture::op(&mut declarations, Op::Constant, &[6, 19, 1]);
    fixture::op(&mut declarations, Op::TypeArray, &[18, 6, 19]);
    fixture::op(
        &mut declarations,
        Op::TypePointer,
        &[20, S::Input as u32, 6],
    );
    fixture::op(&mut declarations, Op::Constant, &[6, 21, 0]);
    f.splice(ptr..ptr, declarations);
    let load = instruction(&f, Op::Load, 0);
    f[load + 3] = 22;
    let mut access = Vec::new();
    fixture::op(&mut access, Op::AccessChain, &[20, 22, 12, 21]);
    f.splice(load..load, access);
    f[3] = 23;
    validate(&f);
    let error = fixture::group(&g, &f).unwrap_err();
    assert!(error.to_string().contains("type mismatch"), "{error}");
}

#[test]
fn refuses_an_observable_unwritten_vertex_result() {
    use spirv::{BuiltIn, Capability, Decoration, StorageClass};
    // Declare position but never write it. The geometry body consumes it
    // as raster position, so this pair cannot use the standalone contract.
    let mut v = vec![spirv::MAGIC_NUMBER, 0x10000, 0, 9, 0];
    let mut put = |k, a: &[u32]| fixture::op(&mut v, k, a);
    put(Op::Capability, &[Capability::Shader as u32]);
    put(Op::MemoryModel, &[0, 1]);
    put(
        Op::EntryPoint,
        &[Model::Vertex as u32, 1, u32::from_le_bytes(*b"main"), 0, 7],
    );
    put(
        Op::Decorate,
        &[7, Decoration::BuiltIn as u32, BuiltIn::Position as u32],
    );
    put(Op::TypeVoid, &[2]);
    put(Op::TypeFunction, &[3, 2]);
    put(Op::TypeFloat, &[4, 32]);
    put(Op::TypeVector, &[5, 4, 4]);
    put(Op::TypePointer, &[6, StorageClass::Output as u32, 5]);
    put(Op::Variable, &[6, 7, StorageClass::Output as u32]);
    put(Op::Function, &[2, 1, 0, 3]);
    put(Op::Label, &[8]);
    put(Op::Return, &[]);
    put(Op::FunctionEnd, &[]);
    validate(&v);
    let g = fixture::geometry(Output::TriangleStrip, 10);
    let err = translate(&[stage(&v, Model::Vertex), stage(&g, Model::Geometry)]).unwrap_err();
    assert!(err.to_string().contains("defined position"), "{err}");
}

#[test]
fn explicit_unspecified_size_cannot_select_the_unit_point_policy() {
    use spirv::{BuiltIn, Decoration, StorageClass};
    let v = fixture::arrays(Model::Vertex); // Writes position, omits point size.
    let mut g = fixture::geometry(Output::Points, 10);
    let input = StorageClass::Input as u32;
    let entry = instruction(&g, Op::EntryPoint, 0);
    let end = entry + (g[entry] >> 16) as usize;
    g[entry] += 1 << 16;
    g.insert(end, 91);
    let mut extra = Vec::new();
    fixture::op(
        &mut extra,
        Op::Decorate,
        &[91, Decoration::BuiltIn as u32, BuiltIn::PointSize as u32],
    );
    let d = instruction(&g, Op::Decorate, 0);
    g.splice(d..d, extra.drain(..));
    fixture::op(&mut extra, Op::TypeArray, &[88, 4, 34]);
    fixture::op(&mut extra, Op::TypePointer, &[89, input, 88]);
    fixture::op(&mut extra, Op::TypePointer, &[90, input, 4]);
    fixture::op(&mut extra, Op::Variable, &[89, 91, input]);
    let var = instruction(&g, Op::Variable, 0);
    g.splice(var..var, extra.drain(..));
    fixture::op(&mut extra, Op::AccessChain, &[90, 92, 91, 30]);
    fixture::op(&mut extra, Op::Load, &[4, 93, 92]);
    let load = instruction(&g, Op::Load, 0);
    g.splice(load..load, extra);
    for n in 0..9 {
        let store = instruction(&g, Op::Store, 3 * n + 2);
        assert_eq!(g[store + 1], 25);
        g[store + 2] = 93;
    }
    validate(&v);
    validate(&g);
    let err = translate(&[stage(&v, Model::Vertex), stage(&g, Model::Geometry)]).unwrap_err();
    assert!(
        err.to_string().contains("unspecified emitted point size"),
        "{err}"
    );
}

#[test]
fn nested_array_contract_and_shared_uniform_stride() {
    let t = fixture::array_program();
    let i = Interface::read(&t.interface, &t.functions).unwrap();
    assert_eq!(i.modes.input, Input::TrianglesAdjacency);
    assert_eq!(i.bindings.len(), 1);
    let b = &i.bindings[0];
    assert_eq!(b.resource, Resource::Uniform { set: 2, binding: 5 });
    assert_eq!(b.min_bytes, 52);
    assert_eq!(b.views.len(), 2);
    for view in &b.views {
        assert_eq!(view.fields.len(), 2);
        assert_eq!(view.fields[0].offset_bytes, 16);
        assert_eq!(view.fields[1].offset_bytes, 48);
    }
    // Recomputing export names cannot legitimize a malformed byte layout.
    let mut bad = i.clone();
    bad.bindings[0].views[0].fields[1].offset_bytes = u32::MAX;
    assert!(Interface::read(
        &serde_json::to_value(&bad).unwrap(),
        &bad.functions().unwrap()
    )
    .is_err());
    for element in 0..2 {
        let f = i.stages[1]
            .inputs
            .iter()
            .find(|f| f.semantic == Semantic::Location(2 + element))
            .unwrap();
        assert_eq!(f.path, [Axis::Array { count: 2, element }]);
    }
    let mut f = fixture::fragment(3);
    let op = instruction(&f, Op::ConvertSToF, 0);
    f[op] = (4 << 16) | Op::ConvertUToF as u32;
    validate(&f);
    let g = fixture::geometry(Output::TriangleStrip, 10);
    assert!(fixture::group(&g, &f)
        .unwrap_err()
        .to_string()
        .contains("signedness"));
}
