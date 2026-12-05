//! Small project-owned SPIR-V programs assembled with symbolic opcodes.
//! No compiler, source names, external corpus or GPU required by unit tests.

use super::*;
use spirv::{
    BuiltIn as B, Capability as C, Decoration as D, ExecutionMode as M, Op, StorageClass as S,
};

pub(super) fn op(w: &mut Vec<u32>, kind: Op, a: &[u32]) {
    w.push(((1 + a.len() as u32) << 16) | kind as u32);
    w.extend_from_slice(a);
}
const MAIN: u32 = u32::from_le_bytes(*b"main");

/// Two invocations per four-vertex adjacency primitive. Primitive one exits
/// early. Cut an incomplete run, a degenerate run, then emit an uncut quad.
/// Each vertex carries a different flat integer, including both builtin IDs
/// and a specialization, to distinguish order and the provoking vertex.
pub(super) fn geometry(output: Output, max: u32) -> Vec<u32> {
    with_input(Input::LinesAdjacency, output, max)
}

pub(super) fn with_input(input: Input, output: Output, max: u32) -> Vec<u32> {
    let mut w = vec![spirv::MAGIC_NUMBER, 0x10000, 0, 100, 0];
    let mut put = |k, a: &[u32]| op(&mut w, k, a);
    put(Op::Capability, &[C::Geometry as u32]);
    let points = output == Output::Points;
    if points {
        put(Op::Capability, &[C::GeometryPointSize as u32]);
    }
    put(Op::MemoryModel, &[0, 1]);
    let mut entry = vec![Model::Geometry as u32, 1, MAIN, 0, 20, 21, 22, 23, 24];
    if points {
        entry.push(25);
    }
    put(Op::EntryPoint, &entry);
    let mode = match output {
        Output::Points => M::OutputPoints,
        Output::LineStrip => M::OutputLineStrip,
        Output::TriangleStrip => M::OutputTriangleStrip,
    };
    let topology = match input {
        Input::Points => M::InputPoints,
        Input::Lines => M::InputLines,
        Input::LinesAdjacency => M::InputLinesAdjacency,
        _ => unreachable!(),
    };
    put(Op::ExecutionMode, &[1, topology as u32]);
    put(Op::ExecutionMode, &[1, mode as u32]);
    put(Op::ExecutionMode, &[1, M::OutputVertices as u32, max]);
    put(Op::ExecutionMode, &[1, M::Invocations as u32, 2]);
    for (id, builtin) in [
        (20, B::Position),
        (21, B::PrimitiveId),
        (22, B::InvocationId),
        (23, B::Position),
    ] {
        put(Op::Decorate, &[id, D::BuiltIn as u32, builtin as u32]);
    }
    if points {
        put(Op::Decorate, &[25, D::BuiltIn as u32, B::PointSize as u32]);
    }
    put(Op::Decorate, &[24, D::Location as u32, 3]);
    put(Op::Decorate, &[24, D::Flat as u32]);
    put(Op::Decorate, &[26, D::SpecId as u32, 7]);
    put(Op::TypeVoid, &[2]);
    put(Op::TypeFunction, &[3, 2]);
    put(Op::TypeFloat, &[4, 32]);
    put(Op::TypeVector, &[5, 4, 4]);
    put(Op::TypeInt, &[6, 32, 1]);
    put(Op::TypeBool, &[7]);
    for i in 0..=10 {
        put(Op::Constant, &[6, 30 + i, i]);
    }
    put(Op::Constant, &[4, 41, 3.0f32.to_bits()]);
    put(Op::SpecConstant, &[6, 26, 5]);
    put(Op::TypeArray, &[8, 5, 30 + input.vertices()]);
    for (id, class, ty) in [
        (9, S::Input, 8),
        (10, S::Input, 5),
        (11, S::Input, 6),
        (12, S::Output, 5),
        (13, S::Output, 6),
        (14, S::Output, 4),
    ] {
        put(Op::TypePointer, &[id, class as u32, ty]);
    }
    for (ty, id, class) in [
        (9, 20, S::Input),
        (11, 21, S::Input),
        (11, 22, S::Input),
        (12, 23, S::Output),
        (13, 24, S::Output),
    ] {
        put(Op::Variable, &[ty, id, class as u32]);
    }
    if points {
        put(Op::Variable, &[14, 25, S::Output as u32]);
    }
    put(Op::Function, &[2, 1, 0, 3]);
    put(Op::Label, &[42]);
    put(Op::Load, &[6, 43, 21]);
    put(Op::Load, &[6, 44, 22]);
    put(Op::IEqual, &[7, 45, 43, 31]);
    put(Op::SelectionMerge, &[47, 0]);
    put(Op::BranchConditional, &[45, 46, 47]);
    put(Op::Label, &[46]);
    put(Op::Return, &[]);
    put(Op::Label, &[47]);
    put(Op::IMul, &[6, 48, 43, 40]);
    put(Op::IAdd, &[6, 49, 48, 44]);
    put(Op::IAdd, &[6, 50, 49, 26]);
    for (i, index) in [0, 1, 2, 2, 2, 0, 1, 2, 3].into_iter().enumerate() {
        if i == 2 {
            // A second cut on an empty strip has no effect.
            put(Op::EndPrimitive, &[]);
            put(Op::EndPrimitive, &[]);
        }
        let n = 51 + i as u32 * 3;
        put(Op::AccessChain, &[10, n, 20, 30 + index % input.vertices()]);
        put(Op::Load, &[5, n + 1, n]);
        put(Op::IAdd, &[6, n + 2, 50, 30 + i as u32]);
        put(Op::Store, &[23, n + 1]);
        put(Op::Store, &[24, n + 2]);
        if points {
            put(Op::Store, &[25, 41]);
        }
        // Ending a primitive after the writes must preserve those writes.
        if i == 5 {
            put(Op::EndPrimitive, &[]);
        }
        put(Op::EmitVertex, &[]);
    }
    put(Op::Return, &[]);
    put(Op::FunctionEnd, &[]);
    w
}

pub(super) fn fragment(location: u32) -> Vec<u32> {
    let mut w = vec![spirv::MAGIC_NUMBER, 0x10000, 0, 20, 0];
    let mut put = |k, a: &[u32]| op(&mut w, k, a);
    put(Op::Capability, &[C::Shader as u32]);
    put(Op::MemoryModel, &[0, 1]);
    put(
        Op::EntryPoint,
        &[Model::Fragment as u32, 1, MAIN, 0, 12, 13],
    );
    put(Op::ExecutionMode, &[1, M::OriginUpperLeft as u32]);
    put(Op::Decorate, &[12, D::Location as u32, location]);
    put(Op::Decorate, &[12, D::Flat as u32]);
    put(Op::Decorate, &[13, D::Location as u32, 0]);
    put(Op::TypeVoid, &[2]);
    put(Op::TypeFunction, &[3, 2]);
    put(Op::TypeFloat, &[4, 32]);
    put(Op::TypeVector, &[5, 4, 4]);
    put(Op::TypeInt, &[6, 32, 1]);
    put(Op::TypePointer, &[7, S::Input as u32, 6]);
    put(Op::TypePointer, &[8, S::Output as u32, 5]);
    for (id, x) in [(9, 0.25f32), (10, 0.5), (11, 1.)] {
        put(Op::Constant, &[4, id, x.to_bits()]);
    }
    put(Op::Variable, &[7, 12, S::Input as u32]);
    put(Op::Variable, &[8, 13, S::Output as u32]);
    put(Op::Function, &[2, 1, 0, 3]);
    put(Op::Label, &[14]);
    put(Op::Load, &[6, 15, 12]);
    put(Op::ConvertSToF, &[4, 16, 15]);
    put(Op::CompositeConstruct, &[5, 17, 16, 9, 10, 11]);
    put(Op::Store, &[13, 17]);
    put(Op::Return, &[]);
    put(Op::FunctionEnd, &[]);
    w
}

pub(super) fn group(g: &[u32], f: &[u32]) -> Result<Translation> {
    translate(&[
        Stage {
            specialization: &[(7, 19)],
            ..stage(g, Model::Geometry)
        },
        stage(f, Model::Fragment),
    ])
}

/// An array crosses both stage boundaries. The outer geometry array has
/// six vertices. Invocation j selects vertex 2*i+j and varying element j.
/// Geometry and fragment share a padded Vulkan uniform array.
pub(super) fn arrays(model: Model) -> Vec<u32> {
    use Op::*;
    let mut w = vec![spirv::MAGIC_NUMBER, 0x10000, 0, 110, 0];
    let mut put = |k, a: &[u32]| op(&mut w, k, a);
    let vars: &[(u32, u32, S)] = match model {
        Model::Vertex => &[
            (20, 31, S::Input),
            (21, 33, S::Input),
            (21, 34, S::Input),
            (26, 35, S::Output),
            (27, 36, S::Output),
        ],
        Model::Geometry => &[
            (23, 31, S::Input),
            (24, 32, S::Input),
            (21, 33, S::Input),
            (26, 35, S::Output),
            (27, 36, S::Output),
            (29, 37, S::Uniform),
        ],
        Model::Fragment => &[
            (22, 32, S::Input),
            (26, 35, S::Output),
            (29, 37, S::Uniform),
        ],
        _ => unreachable!(),
    };
    let cap = if model == Model::Geometry {
        C::Geometry
    } else {
        C::Shader
    };
    put(Capability, &[cap as u32]);
    put(MemoryModel, &[0, 1]);
    let mut entry = vec![model as u32, 1, MAIN, 0];
    entry.extend(vars.iter().filter(|v| v.2 != S::Uniform).map(|v| v.1));
    put(EntryPoint, &entry);
    if model == Model::Geometry {
        put(ExecutionMode, &[1, M::InputTrianglesAdjacency as u32]);
        put(ExecutionMode, &[1, M::OutputTriangleStrip as u32]);
        put(ExecutionMode, &[1, M::OutputVertices as u32, 3]);
        put(ExecutionMode, &[1, M::Invocations as u32, 2]);
    } else if model == Model::Fragment {
        put(ExecutionMode, &[1, M::OriginUpperLeft as u32]);
    }
    let (loc, bi) = (D::Location as u32, D::BuiltIn as u32);
    match model {
        Model::Vertex => {
            put(Decorate, &[31, loc, 0]);
            put(Decorate, &[33, bi, B::VertexIndex as u32]);
            put(Decorate, &[34, bi, B::InstanceIndex as u32]);
        }
        Model::Geometry => {
            put(Decorate, &[31, bi, B::Position as u32]);
            put(Decorate, &[33, bi, B::InvocationId as u32]);
            put(Decorate, &[36, D::NoPerspective as u32]);
        }
        Model::Fragment => {
            put(Decorate, &[35, loc, 0]);
            put(Decorate, &[32, D::NoPerspective as u32]);
        }
        _ => unreachable!(),
    }
    if model != Model::Fragment {
        put(Decorate, &[35, bi, B::Position as u32]);
        put(Decorate, &[36, loc, 2]);
    }
    if model != Model::Vertex {
        put(Decorate, &[32, loc, 2]);
        put(Decorate, &[37, D::DescriptorSet as u32, 2]);
        put(Decorate, &[37, D::Binding as u32, 5]);
    }
    put(Decorate, &[18, D::ArrayStride as u32, 32]);
    put(Decorate, &[19, D::Block as u32]);
    put(MemberDecorate, &[19, 0, D::Offset as u32, 16]);
    put(TypeVoid, &[2]);
    put(TypeFunction, &[3, 2]);
    put(TypeFloat, &[4, 32]);
    put(TypeVector, &[5, 4, 4]);
    put(TypeInt, &[6, 32, 1]);
    for n in 0..=6 {
        put(Constant, &[6, 7 + n, n]);
    }
    put(Constant, &[4, 14, 1f32.to_bits()]);
    put(TypeArray, &[15, 4, 9]);
    put(TypeArray, &[16, 5, 13]);
    put(TypeArray, &[17, 15, 13]);
    put(TypeArray, &[18, 4, 9]);
    put(TypeStruct, &[19, 18]);
    for (id, class, ty) in [
        (20, S::Input, 5),
        (21, S::Input, 6),
        (22, S::Input, 15),
        (23, S::Input, 16),
        (24, S::Input, 17),
        (25, S::Input, 4),
        (26, S::Output, 5),
        (27, S::Output, 15),
        (28, S::Output, 4),
        (29, S::Uniform, 19),
        (30, S::Uniform, 4),
    ] {
        put(TypePointer, &[id, class as u32, ty]);
    }
    for &(ty, id, class) in vars {
        put(Variable, &[ty, id, class as u32]);
    }
    put(Function, &[2, 1, 0, 3]);
    put(Label, &[38]);
    if model != Model::Vertex {
        put(AccessChain, &[30, 40, 37, 7, 7]);
        put(Load, &[4, 41, 40]);
        put(AccessChain, &[30, 42, 37, 7, 8]);
        put(Load, &[4, 43, 42]);
    }
    if model != Model::Fragment {
        put(AccessChain, &[28, 44, 36, 7]);
        put(AccessChain, &[28, 45, 36, 8]);
    }
    match model {
        Model::Vertex => {
            put(Load, &[5, 46, 31]);
            put(Store, &[35, 46]);
            put(Load, &[6, 47, 33]);
            put(Load, &[6, 48, 34]);
            put(IAdd, &[6, 49, 47, 48]);
            put(ConvertSToF, &[4, 50, 47]);
            put(ConvertSToF, &[4, 51, 49]);
            put(Store, &[44, 50]);
            put(Store, &[45, 51]);
        }
        Model::Geometry => {
            put(Load, &[6, 46, 33]);
            for i in 0..3 {
                let n = 50 + 10 * i;
                put(IAdd, &[6, n, 46, 7 + 2 * i]);
                put(AccessChain, &[20, n + 1, 31, n]);
                put(Load, &[5, n + 2, n + 1]);
                put(AccessChain, &[25, n + 3, 32, n, 46]);
                put(Load, &[4, n + 4, n + 3]);
                put(AccessChain, &[25, n + 5, 32, n, 7]);
                put(Load, &[4, n + 6, n + 5]);
                put(FAdd, &[4, n + 7, n + 4, 41]);
                put(FMul, &[4, n + 8, n + 6, 43]);
                put(Store, &[35, n + 2]);
                put(Store, &[44, n + 7]);
                put(Store, &[45, n + 8]);
                put(EmitVertex, &[]);
            }
        }
        Model::Fragment => {
            put(AccessChain, &[25, 46, 32, 7]);
            put(AccessChain, &[25, 47, 32, 8]);
            put(Load, &[4, 48, 46]);
            put(Load, &[4, 49, 47]);
            put(CompositeConstruct, &[5, 50, 48, 49, 43, 14]);
            put(Store, &[35, 50]);
        }
        _ => unreachable!(),
    }
    put(Return, &[]);
    put(FunctionEnd, &[]);
    w
}

pub(super) fn array_program() -> Translation {
    let models = [Model::Vertex, Model::Geometry, Model::Fragment];
    let words = models.map(arrays);
    for w in &words {
        validate(w);
    }
    let stages: [_; 3] = std::array::from_fn(|i| stage(&words[i], models[i]));
    translate(&stages).unwrap()
}
