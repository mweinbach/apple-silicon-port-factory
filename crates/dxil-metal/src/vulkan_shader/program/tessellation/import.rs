//! Isolate an ordinary, parameterless shader body for the shared SPIR-V
//! importer. Only the surrounding Metal functions implement stage semantics.
//! Never pass the internal compute-shaped IR back to Vulkan or export it.
use super::*;
use crate::vulkan_shader::{instructions, Instruction};
use spirv::{
    AddressingModel, BuiltIn as B, Capability, Decoration as D, ExecutionMode as M,
    GlslStd450Op as Glsl, MemoryModel, MemorySemantics as Sem, Op, Scope, StorageClass as S,
};
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct Io {
    pub input: bool,
    pub semantic: Semantic,
    pub position_member: Option<u32>,
}

pub(super) struct Body {
    pub bytes: Vec<u8>,
    pub io: BTreeMap<String, Io>,
    pub layout: StageLayout,
    pub parallel: bool,
}

fn push(out: &mut Vec<u32>, op: Op, args: &[u32]) {
    // All constructed instructions have small fixed arity or keep the
    // operand count of an already framed original.
    out.push(((args.len() as u32 + 1) << 16) | op as u32);
    out.extend(args);
}

fn name(out: &mut Vec<u32>, id: u32, value: &str) {
    let mut bytes = value.as_bytes().to_vec();
    bytes.resize((bytes.len() + 1).next_multiple_of(4), 0);
    let mut args = vec![id];
    args.extend(
        bytes
            .chunks_exact(4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap())),
    );
    push(out, Op::Name, &args);
}

fn mode(modes: &mut Modes, args: &[u32]) -> Result<()> {
    let (&tag, rest) = args
        .split_first()
        .ok_or_else(|| invalid("short execution mode"))?;
    let mut m = Modes::default();
    match (M::from_u32(tag), rest) {
        (Some(M::Triangles), []) => m.domain = Some(Domain::Triangle),
        (Some(M::Quads), []) => m.domain = Some(Domain::Quad),
        (Some(M::Isolines), []) => m.domain = Some(Domain::Isoline),
        (Some(M::SpacingEqual), []) => m.equal_spacing = true,
        (Some(M::SpacingFractionalEven), []) => m.spacing = Some(Spacing::FractionalEven),
        (Some(M::SpacingFractionalOdd), []) => m.spacing = Some(Spacing::FractionalOdd),
        (Some(M::VertexOrderCw), []) => m.order = Some(Order::Cw),
        (Some(M::VertexOrderCcw), []) => m.order = Some(Order::Ccw),
        (Some(M::PointMode), []) => m.point_mode = true,
        (Some(M::OutputVertices), [n]) => m.output_points = Some(*n),
        _ => {
            return Err(unsupported(format!(
                "tessellation execution mode {:?} {rest:?}",
                M::from_u32(tag)
            )))
        }
    }
    *modes = modes.merge(m)?;
    Ok(())
}

#[derive(Default)]
struct Decoration {
    builtin: Option<B>,
    location: Option<u32>,
    patch: bool,
}

impl Decoration {
    fn semantic(&self) -> Result<Semantic> {
        use Semantic::*;
        match (self.builtin, self.location, self.patch) {
            (None, Some(l), false) => Ok(Location(l)),
            (None, Some(l), true) => Ok(Patch(l)),
            (Some(B::Position), None, false) => Ok(Position),
            (Some(B::TessLevelOuter), None, true) => Ok(Outer),
            (Some(B::TessLevelInner), None, true) => Ok(Inner),
            (Some(B::InvocationId), None, false) => Ok(Invocation),
            (Some(B::PrimitiveId), None, false) => Ok(Primitive),
            (Some(B::PatchVertices), None, false) => Ok(PatchVertices),
            (Some(B::TessCoord), None, _) => Ok(TessCoord),
            other => Err(unsupported(format!("tessellation decoration {other:?}"))),
        }
    }
}

#[derive(Default)]
struct Facts {
    entry: u32,
    interface: BTreeSet<u32>,
    modes: Modes,
    tess: bool,
    barriers: bool,
    undef: u32,
    decorations: BTreeMap<u32, Decoration>,
    members: BTreeMap<u32, BTreeMap<u32, B>>,
    pointers: BTreeMap<u32, (S, u32)>,
    arrays: BTreeMap<u32, u32>,
    variables: BTreeMap<u32, (S, u32)>,
    literals: BTreeMap<u32, (u32, u32)>,
    spec: BTreeMap<u32, u32>,
    scalar: BTreeSet<u32>,
    boolean: BTreeSet<u32>,
}

fn builtin(n: u32) -> Result<B> {
    B::from_u32(n).ok_or_else(|| unsupported(format!("builtin {n}")))
}

// The imported IR validates typed values, function calls, CFG and data flow.
// Restrict the original dialect before detaching any interface, including
// operations whose execution environment would differ for compute.
fn result_operand(op: Op) -> Result<Option<usize>> {
    use Op::*;
    let n = match op {
        Nop | Capability | MemoryModel | EntryPoint | ExecutionMode | Source | SourceExtension
        | SourceContinued | Name | MemberName | Line | NoLine | ModuleProcessed | Decorate
        | MemberDecorate | FunctionEnd | Store | ImageWrite | AtomicStore | ControlBarrier
        | Branch | BranchConditional | Switch | SelectionMerge | LoopMerge | Return | ReturnValue
        | Unreachable => {
            return Ok(None)
        }
        ExtInstImport | String | TypeVoid | TypeBool | TypeInt | TypeFloat | TypeVector
        | TypeMatrix | TypeImage | TypeSampler | TypeSampledImage | TypeArray | TypeStruct
        | TypePointer | TypeFunction | Label => 0,
        Constant
        | ConstantComposite
        | ConstantNull
        | ConstantTrue
        | ConstantFalse
        | SpecConstant
        | SpecConstantTrue
        | SpecConstantFalse
        | Undef
        | Variable
        | Function
        | FunctionParameter
        | FunctionCall
        | Load
        | AccessChain
        | InBoundsAccessChain
        | CompositeConstruct
        | CompositeExtract
        | CompositeInsert
        | VectorShuffle
        | VectorExtractDynamic
        | VectorInsertDynamic
        | CopyObject
        | Bitcast
        | ConvertFToS
        | ConvertFToU
        | ConvertSToF
        | ConvertUToF
        | Phi
        | Select
        | IAdd
        | ISub
        | IMul
        | UDiv
        | SDiv
        | UMod
        | SNegate
        | ShiftRightLogical
        | ShiftRightArithmetic
        | ShiftLeftLogical
        | BitwiseOr
        | BitwiseXor
        | BitwiseAnd
        | Not
        | FAdd
        | FSub
        | FMul
        | FDiv
        | FNegate
        | Dot
        | VectorTimesScalar
        | VectorTimesMatrix
        | MatrixTimesVector
        | MatrixTimesScalar
        | MatrixTimesMatrix
        | Transpose
        | LogicalAnd
        | LogicalOr
        | LogicalNot
        | LogicalEqual
        | LogicalNotEqual
        | IEqual
        | INotEqual
        | SLessThan
        | SLessThanEqual
        | SGreaterThan
        | SGreaterThanEqual
        | ULessThan
        | ULessThanEqual
        | UGreaterThan
        | UGreaterThanEqual
        | FOrdEqual
        | FOrdNotEqual
        | FOrdLessThan
        | FOrdLessThanEqual
        | FOrdGreaterThan
        | FOrdGreaterThanEqual
        | ExtInst
        | SampledImage
        | ImageSampleExplicitLod
        | ImageFetch
        | ImageRead
        | ImageQuerySize
        | ImageQuerySizeLod
        | AtomicLoad
        | AtomicExchange
        | AtomicCompareExchange
        | AtomicIIncrement
        | AtomicIDecrement
        | AtomicIAdd
        | AtomicISub
        | AtomicSMin
        | AtomicUMin
        | AtomicSMax
        | AtomicUMax
        | AtomicAnd
        | AtomicOr
        | AtomicXor => 1,
        _ => return Err(unsupported(format!("tessellation opcode {op:?}"))),
    };
    Ok(Some(n))
}

fn facts(stage: &Stage<'_>, insts: &[Instruction<'_>]) -> Result<Facts> {
    if super::super::entries(stage.words)? != [(stage.model, stage.entry.to_owned())] {
        return Err(unsupported("expected one matching tessellation entry"));
    }
    let mut f = Facts::default();
    let mut defined = BTreeMap::new();
    let mut memory = false;
    let mut glsl = BTreeSet::new();
    let mut row_major = BTreeSet::new();
    let mut void = None;
    let mut function = None;
    let mut entry = false;
    for i in insts {
        let op =
            i.op.ok_or_else(|| unsupported("unknown tessellation opcode"))?;
        let a = i.args();
        if let Some(index) = result_operand(op)? {
            let id = *a
                .get(index)
                .ok_or_else(|| invalid(format!("short {op:?}")))?;
            let ty = (index == 1).then_some(a[0]);
            if id == 0 || id >= stage.words[3] || defined.insert(id, ty).is_some() {
                return Err(invalid(format!("invalid or duplicate result %{id}")));
            }
        }
        let bad = || invalid(format!("malformed {op:?}"));
        match (op, a) {
            (Op::MemoryModel, [address, model])
                if !memory
                    && *address == AddressingModel::Logical as u32
                    && *model == MemoryModel::GLSL450 as u32 =>
            {
                memory = true
            }
            (Op::ExtInstImport, [id, name @ ..])
                if name
                    .iter()
                    .flat_map(|x| x.to_le_bytes())
                    .eq(*b"GLSL.std.450\0\0\0\0") =>
            {
                glsl.insert(*id);
            }
            // Arithmetic and geometric operations with direct Naga lowering.
            // In particular do not admit extension instructions with pointer effects.
            (Op::ExtInst, [_, _, set, code, ..])
                if glsl.contains(set)
                    && matches!(
                        Glsl::from_u32(*code),
                        Some(
                            Glsl::Length
                                | Glsl::Distance
                                | Glsl::Normalize
                                | Glsl::FClamp
                                | Glsl::FMix
                                | Glsl::FAbs
                                | Glsl::Floor
                                | Glsl::Ceil
                                | Glsl::Cross
                                | Glsl::FMin
                                | Glsl::FMax
                                | Glsl::Sqrt
                        )
                    ) => {}
            (Op::Capability, [n]) if *n == Capability::Tessellation as u32 => f.tess = true,
            (Op::Capability, [n])
                if matches!(
                    Capability::from_u32(*n),
                    Some(
                        Capability::Shader
                            | Capability::StorageImageExtendedFormats
                            | Capability::StorageImageReadWithoutFormat
                            | Capability::StorageImageWriteWithoutFormat
                            | Capability::ImageQuery
                    )
                ) => {}
            (Op::Capability, _) => {
                return Err(unsupported(format!("tessellation capability {a:?}")))
            }
            (Op::EntryPoint, [_, id, tail @ ..]) => {
                f.entry = *id;
                for &v in &tail[stage.entry.len() / 4 + 1..] {
                    if !f.interface.insert(v) {
                        return Err(bad());
                    }
                }
            }
            (Op::ExecutionMode, [id, rest @ ..]) if *id == f.entry => mode(&mut f.modes, rest)?,
            (Op::Decorate, [id, d, rest @ ..]) => {
                let dec = f.decorations.entry(*id).or_default();
                match (D::from_u32(*d), rest) {
                    (Some(D::BuiltIn), [v]) if dec.builtin.is_none() => {
                        dec.builtin = Some(builtin(*v)?)
                    }
                    (Some(D::Location), [v]) if dec.location.is_none() => dec.location = Some(*v),
                    (Some(D::Patch), []) if !dec.patch => dec.patch = true,
                    (Some(D::SpecId), [v]) if !f.spec.contains_key(id) => {
                        f.spec.insert(*id, *v);
                    }
                    (Some(D::DescriptorSet | D::Binding | D::ArrayStride), [_])
                    | (
                        Some(
                            D::Block
                                | D::BufferBlock
                                | D::NonWritable
                                | D::NonReadable
                                | D::Coherent
                                | D::Restrict
                                | D::RelaxedPrecision
                        ),
                        [],
                    ) => {}
                    _ => {
                        return Err(unsupported(format!(
                            "tessellation decoration {:?} {rest:?}",
                            D::from_u32(*d)
                        )))
                    }
                }
            }
            (Op::MemberDecorate, [id, index, d, rest @ ..]) => match (D::from_u32(*d), rest) {
                (Some(D::BuiltIn), [n]) => {
                    if f.members
                        .entry(*id)
                        .or_default()
                        .insert(*index, builtin(*n)?)
                        .is_some()
                    {
                        return Err(bad());
                    }
                }
                (Some(D::RowMajor), []) => {
                    row_major.insert((*id, *index));
                }
                (Some(D::Offset), [_])
                | (Some(D::MatrixStride), [16])
                | (
                    Some(
                        D::ColMajor
                            | D::NonWritable
                            | D::NonReadable
                            | D::Coherent
                            | D::Restrict
                            | D::RelaxedPrecision
                    ),
                    [],
                ) => {}
                _ => {
                    return Err(unsupported(format!(
                        "tessellation member decoration {:?}",
                        D::from_u32(*d)
                    )))
                }
            },
            (Op::TypePointer, [id, storage, base]) => {
                let s = S::from_u32(*storage).ok_or_else(bad)?;
                if !matches!(
                    s,
                    S::Input
                        | S::Output
                        | S::Function
                        | S::Uniform
                        | S::StorageBuffer
                        | S::UniformConstant
                        | S::PushConstant
                ) {
                    return Err(unsupported(format!("tessellation storage {s:?}")));
                }
                f.pointers.insert(*id, (s, *base));
            }
            (Op::TypeArray, [id, base, _]) => {
                f.arrays.insert(*id, *base);
            }
            (Op::Variable, [ty, id, storage, rest @ ..]) => {
                let &(s, base) = f.pointers.get(ty).ok_or_else(bad)?;
                if s as u32 != *storage || !rest.is_empty() && s != S::Function {
                    return Err(bad());
                }
                if s != S::Function {
                    f.variables.insert(*id, (s, base));
                }
            }
            (Op::TypeInt, [id, 32, 0 | 1]) | (Op::TypeFloat, [id, 32]) => {
                f.scalar.insert(*id);
            }
            (Op::TypeBool, [id]) => {
                f.boolean.insert(*id);
            }
            (Op::Constant, [ty, id, value]) => {
                f.literals.insert(*id, (*ty, *value));
            }
            (Op::TypeVoid, [id]) => void = Some(*id),
            (Op::Function, [ty, id, _, _]) if function.is_none() => {
                function = Some(*id);
                if *id == f.entry {
                    if Some(*ty) != void {
                        return Err(invalid("non-void tessellation entry"));
                    }
                    entry = true;
                }
            }
            (Op::FunctionEnd, []) if function.is_some() => function = None,
            (Op::FunctionParameter, _) if function == Some(f.entry) => return Err(bad()),
            (Op::Load, [_, _, _]) | (Op::Store, [_, _]) => {}
            (Op::Load, [_, _, _, m, ..]) | (Op::Store, [_, _, m, ..]) if *m & 1 == 0 => {}
            (Op::ControlBarrier, [_, _, _])
                if stage.model == Some(Model::TessellationControl) && function == Some(f.entry) =>
            {
                f.barriers = true
            }
            (Op::Undef, [_, _]) => f.undef += 1,
            (Op::FunctionParameter, [ty, _])
                if f.pointers.get(ty).is_some_and(|(s, _)| *s != S::Function) =>
            {
                return Err(unsupported("escaping tessellation interface pointer"))
            }
            (Op::TypeImage, [_, _, 1, 0 | 2, 0, 0, 1 | 2, _]) => {} // sampled or storage 2D
            (Op::ImageSampleExplicitLod, [_, _, _, _, 2, _]) => {}
            (
                Op::MemoryModel
                | Op::ExtInstImport
                | Op::ExtInst
                | Op::TypeVoid
                | Op::Function
                | Op::FunctionEnd
                | Op::Load
                | Op::Store
                | Op::EntryPoint
                | Op::ExecutionMode
                | Op::Decorate
                | Op::MemberDecorate
                | Op::TypePointer
                | Op::TypeArray
                | Op::Variable
                | Op::TypeInt
                | Op::TypeFloat
                | Op::TypeBool
                | Op::Constant
                | Op::ControlBarrier
                | Op::Undef
                | Op::TypeImage
                | Op::ImageSampleExplicitLod,
                _,
            ) => return Err(unsupported(format!("tessellation {op:?} {a:?}"))),
            _ => {}
        }
    }
    if !f.tess
        || !memory
        || !entry
        || function.is_some()
        || !f.interface.iter().all(|id| f.variables.contains_key(id))
    {
        return Err(invalid(
            "missing tessellation capability, entry or interface variable",
        ));
    }
    check_access(&f, insts, &defined, &row_major)?;
    Ok(f)
}

// Naga derives pointer and load types from expressions. Check the original
// declared types too, before collapsing storage classes. Its row-major
// transpose happens at member access, so disallow aggregate loads that
// could bypass that access.
fn check_access(
    f: &Facts,
    insts: &[Instruction<'_>],
    defined: &BTreeMap<u32, Option<u32>>,
    members: &BTreeSet<(u32, u32)>,
) -> Result<()> {
    let ty = |id: &u32| {
        defined
            .get(id)
            .copied()
            .flatten()
            .ok_or_else(|| invalid(format!("missing typed value %{id}")))
    };
    let pointer = |id: &u32| {
        f.pointers
            .get(&ty(id)?)
            .copied()
            .ok_or_else(|| invalid(format!("expected pointer %{id}")))
    };
    let mut elements = BTreeMap::new();
    let mut structs = BTreeMap::new();
    let mut matrices = BTreeSet::new();
    let mut aggregates = BTreeSet::new();
    for i in insts {
        match (i.op, i.args()) {
            (Some(Op::TypeMatrix | Op::TypeVector), [id, base, _]) => {
                if i.op == Some(Op::TypeMatrix) {
                    matrices.insert(*id);
                }
                elements.insert(*id, *base);
            }
            (Some(Op::TypeStruct), [id, types @ ..]) => {
                structs.insert(*id, types);
                for (index, ty) in types.iter().enumerate() {
                    if members.contains(&(*id, index as u32)) {
                        if !matrices.contains(ty) {
                            return Err(unsupported("row-major matrix aggregate"));
                        }
                        aggregates.insert(*id);
                    }
                    if aggregates.contains(ty) {
                        aggregates.insert(*id);
                    }
                }
            }
            (Some(Op::TypeArray), [id, base, _]) if aggregates.contains(base) => {
                aggregates.insert(*id);
            }
            (Some(Op::Load), [ty, ..]) if aggregates.contains(ty) => {
                return Err(unsupported("whole row-major block load"))
            }
            (Some(Op::Load), [t, _, p, ..]) if pointer(p)?.1 != *t => {
                return Err(invalid("load type mismatch"))
            }
            (Some(Op::Store), [p, v, ..]) if pointer(p)?.1 != ty(v)? => {
                return Err(invalid("store type mismatch"))
            }
            (Some(Op::AccessChain | Op::InBoundsAccessChain), [_, id, p, indices @ ..]) => {
                let (s, mut base) = pointer(p)?;
                for index in indices {
                    ty(index)?;
                    base = if let Some(types) = structs.get(&base) {
                        let i = f
                            .literals
                            .get(index)
                            .ok_or_else(|| unsupported("nonliteral struct member"))?
                            .1;
                        *types
                            .get(i as usize)
                            .ok_or_else(|| invalid("struct member index"))?
                    } else {
                        *elements
                            .get(&base)
                            .or_else(|| f.arrays.get(&base))
                            .ok_or_else(|| invalid("nonaggregate access"))?
                    }
                }
                if pointer(id)? != (s, base) {
                    return Err(invalid("access chain type mismatch"));
                }
            }
            (Some(Op::AccessChain | Op::InBoundsAccessChain), _) => {
                return Err(invalid("short access chain"))
            }
            _ => {}
        }
    }
    Ok(())
}

// gl_PerVertex often declares PointSize and clip/cull arrays even when
// only Position is used. Admit those declarations only if no access observes
// another member. Follow split chains and reject whole-block reads or escapes.
fn interface(f: &Facts, insts: &[Instruction<'_>]) -> Result<BTreeMap<u32, Io>> {
    let mut result = BTreeMap::new();
    let mut blocks = BTreeMap::new();
    let default = Decoration::default();
    for (&id, &(s, ty)) in &f.variables {
        if !matches!(s, S::Input | S::Output) {
            continue;
        }
        if !f.interface.contains(&id) {
            return Err(invalid(format!("missing interface %{id}")));
        }
        let dec = f.decorations.get(&id).unwrap_or(&default);
        let base = f.arrays.get(&ty);
        let (semantic, position_member) = if let Some(members) = f.members.get(base.unwrap_or(&ty))
        {
            if dec.builtin.is_some() || dec.location.is_some() || dec.patch {
                return Err(unsupported("decorated built-in block"));
            }
            let positions: Vec<_> = members
                .iter()
                .filter(|(_, b)| **b == B::Position)
                .map(|(&i, _)| i)
                .collect();
            let [index] = positions[..] else {
                return Err(unsupported("expected a Position block"));
            };
            blocks.insert(id, (usize::from(base.is_some()), index));
            (Semantic::Position, Some(index))
        } else {
            (dec.semantic()?, None)
        };
        result.insert(
            id,
            Io {
                input: s == S::Input,
                semantic,
                position_member,
            },
        );
    }
    for i in insts {
        let a = i.args();
        match (i.op, a) {
            (Some(Op::AccessChain | Op::InBoundsAccessChain), [_, id, ptr, indices @ ..]) => {
                if let Some(&(skip, member)) = blocks.get(ptr) {
                    if let Some(index) = indices.get(skip) {
                        if f.literals.get(index).map(|v| v.1) != Some(member) {
                            return Err(unsupported(
                                "access to non-Position built-in block member",
                            ));
                        }
                    } else {
                        blocks.insert(*id, (skip - indices.len(), member));
                    }
                }
            }
            (Some(Op::Load), [_, _, ptr, ..]) | (Some(Op::Store), [ptr, ..])
                if blocks.contains_key(ptr) =>
            {
                return Err(unsupported("whole built-in block access"))
            }
            (Some(Op::CopyObject | Op::Phi | Op::Select), [ty, ..])
                if f.pointers.contains_key(ty) =>
            {
                return Err(unsupported("indirect interface pointer"))
            }
            _ => {}
        }
    }
    Ok(result)
}

fn literal(f: &Facts, id: u32) -> Result<(u32, u32)> {
    f.literals
        .get(&id)
        .copied()
        .ok_or_else(|| unsupported("expected an ordinary scope/semantics literal"))
}

fn storage(s: u32, parallel: bool) -> u32 {
    match S::from_u32(s) {
        Some(S::Input) => S::Private as u32,
        Some(S::Output) if parallel => S::Workgroup as u32,
        Some(S::Output) => S::Private as u32,
        _ => s,
    }
}

pub(super) struct Source<'a> {
    stage: Stage<'a>,
    insts: Vec<Instruction<'a>>,
    facts: Facts,
}
impl Source<'_> {
    pub(super) fn modes(&self) -> Modes {
        self.facts.modes
    }
}

pub(super) fn read<'a>(stage: &Stage<'a>) -> Result<Source<'a>> {
    let insts = instructions(stage.words)?;
    let facts = facts(stage, &insts)?;
    Ok(Source {
        stage: *stage,
        insts,
        facts,
    })
}

pub(super) fn lower(source: Source<'_>, modes: Modes) -> Result<Body> {
    let Source {
        stage,
        insts,
        facts: mut f,
    } = source;
    let io = interface(&f, &insts)?;
    let control = stage.model == Some(Model::TessellationControl);
    // In Vulkan pipelines either module can supply any shared execution
    // mode. Bake in only the facts needed to compile this particular stage.
    if control {
        if !modes
            .output_points
            .is_some_and(|n| (1..=MAX_POINTS).contains(&n))
        {
            return Err(unsupported("control requires OutputVertices in 1..32"));
        }
        f.modes.output_points = modes.output_points;
        if modes.spacing.is_some() {
            f.modes.spacing = modes.spacing;
        }
        if modes.domain == Some(Domain::Isoline) {
            f.modes.domain = modes.domain;
        }
    } else {
        f.modes.domain = modes.domain;
        if modes.point_mode {
            f.modes.point_mode = true;
        }
    }
    let mut overrides: BTreeMap<_, _> = stage.specialization.iter().copied().collect();
    if overrides.len() != stage.specialization.len() {
        return Err(invalid("duplicate specialization ID"));
    }
    let mut layout = StageLayout {
        source_sha256: crate::vulkan_store::digest(
            &stage
                .words
                .iter()
                .flat_map(|w| w.to_le_bytes())
                .collect::<Vec<_>>(),
        ),
        entry: stage.entry.into(),
        modes: f.modes,
        inputs: vec![],
        outputs: vec![],
        resources: vec![],
        specialization: BTreeMap::new(),
        undef_instructions: f.undef,
        threads_per_patch: if !control {
            0
        } else if f.barriers {
            f.modes.output_points.unwrap_or(0)
        } else {
            1
        },
    };
    let mut out = stage.words[..5].to_vec();
    push(&mut out, Op::Capability, &[Capability::Shader as u32]);
    let mut named = BTreeMap::new();
    let mut barrier = None;
    if let Some(i) = insts.iter().find(|i| i.op == Some(Op::ControlBarrier)) {
        if out[3] >= 0x003f_ffff {
            return Err(unsupported("no ID for patch barrier"));
        }
        barrier = Some((literal(&f, i.args()[0])?.0, out[3]));
        out[3] += 1;
    }
    let mut declare = barrier;
    for i in &insts {
        let op = i.op.unwrap(); // checked by facts
        let a = i.args();
        match (op, a) {
            (
                Op::Capability
                | Op::ExecutionMode
                | Op::Name
                | Op::MemberName
                | Op::Source
                | Op::SourceExtension
                | Op::SourceContinued
                | Op::String
                | Op::Line
                | Op::NoLine
                | Op::ModuleProcessed,
                _,
            ) => {}
            (Op::EntryPoint, _) => {
                let mut args = vec![
                    Model::GLCompute as u32,
                    f.entry,
                    u32::from_le_bytes(*b"body"),
                    0,
                ];
                // The rewritten globals are private, workgroup or resources.
                // From SPIR-V 1.4 the interface lists these classes too.
                if stage.words[1] >= 0x10400 {
                    args.extend(&f.interface);
                }
                if args.len() >= u16::MAX as usize {
                    return Err(unsupported("oversized internal interface"));
                }
                push(&mut out, Op::EntryPoint, &args);
                push(
                    &mut out,
                    Op::ExecutionMode,
                    &[
                        f.entry,
                        M::LocalSize as u32,
                        layout.threads_per_patch.max(1),
                        1,
                        1,
                    ],
                );
                for (&id, _) in &io {
                    name(&mut out, id, &format!("pfIo{id}x"));
                }
            }
            (Op::Decorate, [id, d, ..])
                if matches!(
                    D::from_u32(*d),
                    Some(D::BuiltIn | D::Location | D::Patch | D::SpecId)
                ) || *d == D::Block as u32 && f.members.contains_key(id) => {}
            (Op::MemberDecorate, [_, _, d, ..]) if *d == D::BuiltIn as u32 => {}
            (Op::TypePointer, [id, s, base]) => {
                push(&mut out, op, &[*id, storage(*s, f.barriers), *base])
            }
            (Op::Variable, [ty, id, s]) => push(&mut out, op, &[*ty, *id, storage(*s, f.barriers)]),
            (
                Op::SpecConstant | Op::SpecConstantTrue | Op::SpecConstantFalse,
                [ty, id, tail @ ..],
            ) => {
                let key = f
                    .spec
                    .remove(id)
                    .ok_or_else(|| unsupported("scalar specialization without SpecId"))?;
                let (default, boolean) = match (op, tail) {
                    (Op::SpecConstant, [v]) if f.scalar.contains(ty) => (*v, false),
                    (Op::SpecConstantTrue | Op::SpecConstantFalse, [])
                        if f.boolean.contains(ty) =>
                    {
                        (u32::from(op == Op::SpecConstantTrue), true)
                    }
                    _ => return Err(unsupported("expected scalar 32-bit or bool specialization")),
                };
                let bits = overrides.remove(&key).unwrap_or(default);
                if layout.specialization.insert(key, bits).is_some() {
                    return Err(invalid("duplicate SpecId"));
                }
                if boolean {
                    let op = match bits {
                        0 => Op::ConstantFalse,
                        1 => Op::ConstantTrue,
                        _ => return Err(invalid("boolean specialization must be 0 or 1")),
                    };
                    push(&mut out, op, &[*ty, *id]);
                } else {
                    push(&mut out, Op::Constant, &[*ty, *id, bits]);
                }
            }
            (Op::Function, _) => {
                if let Some((ty, id)) = declare.take() {
                    push(
                        &mut out,
                        Op::Constant,
                        &[
                            ty,
                            id,
                            (Sem::ACQUIRE_RELEASE | Sem::WORKGROUP_MEMORY).bits(),
                        ],
                    );
                }
                out.extend(i.words);
            }
            (Op::ControlBarrier, [exec, mem, sem]) => {
                let wg = Scope::Workgroup as u32;
                let memory = literal(&f, *mem)?.1;
                let bits = literal(&f, *sem)?.1;
                if literal(&f, *exec)?.1 != wg
                    || ![wg, Scope::Invocation as u32].contains(&memory)
                    || bits != 0
                        && (memory != wg
                            || bits != (Sem::ACQUIRE_RELEASE | Sem::OUTPUT_MEMORY).bits())
                {
                    return Err(unsupported("tessellation barrier scope or semantics"));
                }
                // Even an execution-only TCS barrier delimits output phases.
                // Outputs now live in Metal threadgroup memory.
                push(&mut out, op, &[*exec, *exec, barrier.unwrap().1]);
            }
            _ => out.extend(i.words),
        }
    }
    if !overrides.is_empty() || !f.spec.is_empty() {
        return Err(invalid("unresolved specialization ID"));
    }
    for (id, v) in io {
        named.insert(format!("pfIo{id}x"), v);
    }
    Ok(Body {
        bytes: out.into_iter().flat_map(u32::to_le_bytes).collect(),
        io: named,
        layout,
        parallel: f.barriers,
    })
}
