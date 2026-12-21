//! Import one checked body into Naga as a library function. Geometry IO and
//! emit/cut have no Naga entry model. Keep their decorations separately,
//! privatize the IO, and represent each event as an ordered Store to a fresh
//! private variable. The body writer consumes those exact stores before any
//! optimization. There is no intermediate compute entry or inferred stage.

use super::*;
use crate::vulkan_shader::{instructions, opcode};
use naga::{
    valid::{Capabilities, ModuleInfo, ValidationFlags, Validator},
    Handle,
};
use spirv::{
    BuiltIn, Capability, Decoration as D, ExecutionMode as E, GlslStd450Op as G, Op,
    StorageClass as S,
};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default, Clone, Copy)]
pub(super) struct Attr {
    pub block: bool,
    pub buffer_block: bool,
    pub location: Option<u32>,
    pub builtin: Option<BuiltIn>,
    pub interpolation: Option<Interpolation>,
}

pub(super) struct Module {
    pub ir: naga::Module,
    pub info: ModuleInfo,
    pub function: Handle<naga::Function>,
    pub stage: StageInfo,
    pub modes: Option<Modes>,
    pub attrs: BTreeMap<(u32, Option<u32>), Attr>,
    pub storage: BTreeMap<u32, S>,
    pub split: crate::spirv_metal::SplitBindings,
    pub emit: u32,
    pub end: u32,
}

// Replace debug names. This keeps identically shaped blocks with different
// member decorations distinct in the Naga type arena.
pub(super) fn id(name: &Option<String>) -> Result<u32> {
    name.as_deref()
        .and_then(|n| n.parse().ok())
        .ok_or_else(|| invalid("lost SPIR-V identity"))
}

fn put(words: &mut Vec<u32>, op: Op, args: &[u32]) {
    words.push(opcode(op, args.len() as u32 + 1));
    words.extend_from_slice(args);
}

fn name(names: &mut Vec<u32>, id: u32) {
    let mut bytes = id.to_string().into_bytes();
    bytes.push(0);
    bytes.resize(bytes.len().next_multiple_of(4), 0);
    let mut args = vec![id];
    args.extend(
        bytes
            .chunks_exact(4)
            .map(|b| u32::from_le_bytes(b.try_into().unwrap())),
    );
    put(names, Op::Name, &args);
}

#[derive(Default)]
struct Execution {
    input: Option<Input>,
    output: Option<Output>,
    vertices: Option<u32>,
    invocations: Option<u32>,
    upper_left: bool,
}

fn once<T>(slot: &mut Option<T>, value: T) -> Result<()> {
    if slot.replace(value).is_some() {
        Err(invalid("duplicate mode or decoration"))
    } else {
        Ok(())
    }
}

impl Execution {
    fn set(&mut self, source: Source, mode: u32, args: &[u32]) -> Result<()> {
        if source == Source::Fragment
            && mode == E::OriginUpperLeft as u32
            && args.is_empty()
            && !self.upper_left
        {
            self.upper_left = true;
            return Ok(());
        }
        if source != Source::Geometry {
            return Err(unsupported(format!("execution mode {mode}")));
        }
        match (E::from_u32(mode), args) {
            (Some(E::InputPoints), []) => once(&mut self.input, Input::Points),
            (Some(E::InputLines), []) => once(&mut self.input, Input::Lines),
            (Some(E::InputLinesAdjacency), []) => once(&mut self.input, Input::LinesAdjacency),
            (Some(E::Triangles), []) => once(&mut self.input, Input::Triangles),
            (Some(E::InputTrianglesAdjacency), []) => {
                once(&mut self.input, Input::TrianglesAdjacency)
            }
            (Some(E::OutputPoints), []) => once(&mut self.output, Output::Points),
            (Some(E::OutputLineStrip), []) => once(&mut self.output, Output::LineStrip),
            (Some(E::OutputTriangleStrip), []) => once(&mut self.output, Output::TriangleStrip),
            (Some(E::OutputVertices), [n]) => once(&mut self.vertices, *n),
            (Some(E::Invocations), [n]) => once(&mut self.invocations, *n),
            _ => Err(unsupported(format!("execution mode {mode} {args:?}"))),
        }
    }

    fn finish(self, source: Source) -> Result<Option<Modes>> {
        if source == Source::Fragment && !self.upper_left {
            return Err(invalid("missing OriginUpperLeft"));
        }
        if source != Source::Geometry {
            return Ok(None);
        }
        Ok(Some(Modes {
            input: self
                .input
                .ok_or_else(|| invalid("missing input topology"))?,
            output: self
                .output
                .ok_or_else(|| invalid("missing output topology"))?,
            max_vertices: self
                .vertices
                .ok_or_else(|| invalid("missing OutputVertices"))?,
            invocations: self.invocations.unwrap_or(1),
        }))
    }
}

#[derive(Default)]
struct Decorations {
    attrs: BTreeMap<(u32, Option<u32>), Attr>,
    spec: BTreeMap<u32, u32>,
    seen: BTreeSet<(u32, Option<u32>, u32)>,
}

impl Decorations {
    // Only the physical buffer decorations go into Naga. Unknown annotations
    // could carry an unrepresented execution, interpolation or layout contract.
    fn keep(&mut self, target: u32, member: Option<u32>, dec: u32, args: &[u32]) -> Result<bool> {
        if !self.seen.insert((target, member, dec)) {
            return Err(invalid("duplicate decoration"));
        }
        let a = self.attrs.entry((target, member)).or_default();
        match (D::from_u32(dec), args) {
            (Some(D::Location), [n]) => a.location = Some(*n),
            (Some(D::BuiltIn), [v]) => {
                a.builtin = Some(BuiltIn::from_u32(*v).ok_or_else(|| unsupported("builtin"))?)
            }
            (Some(D::Flat), []) => once(&mut a.interpolation, Interpolation::Flat)?,
            (Some(D::NoPerspective), []) => once(&mut a.interpolation, Interpolation::Linear)?,
            (Some(D::SpecId), [n]) if member.is_none() => {
                self.spec.insert(target, *n);
            }
            (Some(D::Block), []) if member.is_none() => a.block = true,
            (Some(D::BufferBlock), []) if member.is_none() => {
                a.block = true;
                a.buffer_block = true;
                return Ok(true);
            }
            (Some(D::NonWritable | D::NonReadable | D::Coherent | D::Restrict), []) => {
                return Ok(true)
            }
            (Some(D::RelaxedPrecision), []) => return Ok(false),
            (Some(D::DescriptorSet | D::Binding), [_]) if member.is_none() => return Ok(true),
            (Some(D::Offset), [n]) if member.is_some() && *n <= (1 << 28) && n % 4 == 0 => {
                return Ok(true)
            }
            (Some(D::ArrayStride), [n])
                if member.is_none() && (4..=(1 << 28)).contains(n) && n % 4 == 0 =>
            {
                return Ok(true)
            }
            (Some(D::ColMajor), []) | (Some(D::MatrixStride), [16]) if member.is_some() => {
                return Ok(true)
            }
            _ => {
                return Err(unsupported(format!(
                    "decoration {:?} {args:?}",
                    D::from_u32(dec)
                )))
            }
        }
        Ok(false)
    }
}

// Check shape before import. In particular never lose volatile memory operands,
// decoration constraints, multiple streams or a helper body.
fn value_op(op: Op, args: &[u32], glsl: Option<u32>, source: Source) -> bool {
    use Op::*;
    match (op, args) {
        (AccessChain | InBoundsAccessChain | CompositeExtract, [_, _, _, _, ..])
        | (CompositeConstruct, [_, _, _, ..])
        | (CompositeInsert, [_, _, _, _, _, ..]) => true,
        (VectorShuffle, [_, _, _, _, lanes @ ..]) => {
            (2..=4).contains(&lanes.len()) && !lanes.contains(&u32::MAX)
        }
        (Load, [_, _, _]) => true,
        (Load, [_, _, _, mask, ..]) => *mask & spirv::MemoryAccess::VOLATILE.bits() == 0,
        (
            CopyObject | Transpose | FNegate | SNegate | LogicalNot | Not | ConvertSToF
            | ConvertUToF | ConvertFToS | ConvertFToU | Bitcast | ImageQuerySize,
            [_, _, _],
        ) => true,
        (
            FAdd | FSub | FMul | FDiv | IAdd | ISub | IMul | UDiv | SDiv | UMod
            | ShiftLeftLogical | ShiftRightLogical | ShiftRightArithmetic | VectorTimesScalar
            | MatrixTimesScalar | VectorTimesMatrix | MatrixTimesVector | MatrixTimesMatrix | Dot
            | IEqual | INotEqual | SLessThan | SLessThanEqual | SGreaterThan | SGreaterThanEqual
            | ULessThan | ULessThanEqual | UGreaterThan | UGreaterThanEqual | FOrdEqual
            | FOrdNotEqual | FOrdLessThan | FOrdLessThanEqual | FOrdGreaterThan
            | FOrdGreaterThanEqual | LogicalAnd | LogicalOr | BitwiseAnd | BitwiseOr | BitwiseXor
            | SampledImage | ImageQuerySizeLod,
            [_, _, _, _],
        ) => true,
        (Select, [_, _, _, _, _]) => true,
        (ImageSampleExplicitLod | ImageFetch | ImageRead, [_, _, _, _, ..]) => true,
        (ImageSampleImplicitLod, [_, _, _, _, ..]) if source == super::Source::Fragment => true,
        (AtomicLoad | AtomicIIncrement | AtomicIDecrement, [_, _, _, _, _]) => true,
        (
            AtomicExchange | AtomicIAdd | AtomicISub | AtomicSMin | AtomicUMin | AtomicSMax
            | AtomicUMax | AtomicAnd | AtomicOr | AtomicXor,
            [_, _, _, _, _, _],
        ) => true,
        (AtomicCompareExchange, [_, _, _, _, _, _, _, _]) => true,
        (ExtInst, [_, _, set, op, rest @ ..]) if Some(*set) == glsl => matches!(
            (G::from_u32(*op), rest),
            (
                Some(
                    G::FAbs
                        | G::Sin
                        | G::Cos
                        | G::Floor
                        | G::Ceil
                        | G::Sqrt
                        | G::MatrixInverse
                        | G::Normalize
                ),
                [_],
            ) | (Some(G::Cross | G::FMin | G::FMax | G::SMin | G::SMax | G::UMin | G::UMax), [_, _])
                | (Some(G::FClamp | G::FMix | G::UClamp | G::SClamp), [_, _, _])
        ),
        _ => false,
    }
}

fn class(raw: u32) -> Result<S> {
    match S::from_u32(raw) {
        Some(
            s @ (S::Input
            | S::Output
            | S::Uniform
            | S::StorageBuffer
            | S::PushConstant
            | S::UniformConstant
            | S::Function),
        ) => Ok(s),
        _ => Err(unsupported(format!("storage class {raw}"))),
    }
}

fn private(s: S) -> u32 {
    if matches!(s, S::Input | S::Output) {
        S::Private as u32
    } else {
        s as u32
    }
}

pub(super) fn read(stage: Stage<'_>) -> Result<Module> {
    let source = match stage.model {
        Some(Model::Vertex) => Source::Vertex,
        Some(Model::Geometry) => Source::Geometry,
        Some(Model::Fragment) => Source::Fragment,
        _ => return Err(unsupported("stage")),
    };
    if super::super::entries(stage.words)? != [(stage.model, stage.entry.to_owned())] {
        return Err(invalid("expected a single matching entry"));
    }
    let insts = instructions(stage.words)?;
    let entry = insts
        .iter()
        .find(|i| i.op == Some(Op::EntryPoint))
        .ok_or_else(|| invalid("entry"))?
        .args();
    let entry_id = entry[1];
    let ids = &entry[2 + (stage.entry.len() + 1).div_ceil(4)..];
    let interface: BTreeSet<_> = ids.iter().copied().collect();
    if interface.len() != ids.len() {
        return Err(invalid("duplicate interface ID"));
    }
    let bound = stage.words[3];
    if bound > 0x003f_ffff - 5 {
        return Err(unsupported("ID space exhausted"));
    }
    let (emit, end, pointer, truth) = (bound, bound + 1, bound + 2, bound + 3);
    let mut bool_ty = None;
    let mut header = stage.words[..5].to_vec();
    header[3] = bound + 5;
    put(&mut header, Op::Capability, &[Capability::Shader as u32]);
    let (mut names, mut annotations, mut declarations, mut body) = (vec![], vec![], vec![], vec![]);
    let (mut storage, mut sizes, mut constants, mut scalars) = (
        BTreeMap::new(),
        BTreeMap::<u32, (u64, u32)>::new(),
        BTreeMap::new(),
        BTreeMap::<u32, Scalar>::new(),
    );
    let (mut decorations, mut execution) = (Decorations::default(), Execution::default());
    let (mut memory, mut capability, mut function, mut done) = (false, false, false, false);
    let (mut defs, mut specs) = (BTreeSet::new(), BTreeMap::new());
    super::super::group::check_constants(stage.specialization)?;
    let mut overrides: BTreeMap<_, _> = stage.specialization.iter().copied().collect();
    let mut glsl = None;
    for i in &insts {
        let op = i.op.ok_or_else(|| unsupported("unknown opcode"))?;
        let a = i.args();
        let mut define = |id: u32| -> Result<()> {
            if id == 0 || id >= bound || !defs.insert(id) {
                return Err(invalid(format!("bad result ID %{id}")));
            }
            Ok(())
        };
        let size = |id: &u32| {
            sizes
                .get(id)
                .copied()
                .ok_or_else(|| invalid("missing element type"))
        };
        if done {
            return Err(unsupported("multiple functions or trailing instructions"));
        }
        if matches!((op, a), (Op::Nop | Op::NoLine, []) | (Op::Line, [_, _, _])) {
            continue;
        }
        if function {
            match (op, a) {
                (Op::Variable, [_, id, s]) if *s == S::Function as u32 => define(*id)?,
                (Op::Label, [id]) => define(*id)?,
                (Op::Store, [_, _])
                | (Op::ImageWrite, [_, _, _, ..])
                | (Op::AtomicStore, [_, _, _, _])
                | (Op::Branch, [_])
                | (Op::BranchConditional, [_, _, _])
                | (Op::SelectionMerge, [_, 0])
                | (Op::LoopMerge, [_, _, 0])
                | (Op::Return, []) => {}
                (Op::Store, [_, _, mask, ..])
                    if *mask & spirv::MemoryAccess::VOLATILE.bits() == 0 => {}
                (Op::EmitVertex | Op::EndPrimitive, []) if source == Source::Geometry => {
                    put(
                        &mut body,
                        Op::Store,
                        &[if op == Op::EmitVertex { emit } else { end }, truth],
                    );
                    continue;
                }
                (Op::FunctionEnd, []) => done = true,
                _ if value_op(op, a, glsl, source) => define(a[1])?,
                _ => return Err(unsupported(format!("body Op{op:?} or operands"))),
            }
            body.extend_from_slice(i.words);
            continue;
        }
        match (op, a) {
            (Op::Capability, [v]) => match Capability::from_u32(*v) {
                Some(Capability::Shader) => capability |= source != Source::Geometry,
                Some(Capability::Geometry) if source == Source::Geometry => capability = true,
                Some(Capability::GeometryPointSize) if source == Source::Geometry => {}
                Some(Capability::StorageImageExtendedFormats | Capability::ImageQuery) => {
                    header.extend_from_slice(i.words);
                }
                // Formatless 2D storage images are rewritten to concrete scalar-class
                // carrier formats before handing the module to Naga, so strip the
                // capability words that Naga rejects.
                Some(
                    Capability::StorageImageReadWithoutFormat
                    | Capability::StorageImageWriteWithoutFormat,
                ) => {}
                _ => return Err(unsupported(format!("capability {v}"))),
            },
            (Op::ExtInstImport, [id, words @ ..])
                if words
                    .iter()
                    .flat_map(|v| v.to_le_bytes())
                    .eq(*b"GLSL.std.450\0\0\0\0") =>
            {
                define(*id)?;
                once(&mut glsl, *id)?;
                header.extend_from_slice(i.words);
            }
            (Op::MemoryModel, [0, 1]) if !memory => {
                memory = true;
                header.extend_from_slice(i.words);
            }
            (Op::EntryPoint, _) => {}
            (Op::ExecutionMode, [id, mode, rest @ ..]) if *id == entry_id => {
                execution.set(source, *mode, rest)?
            }
            (
                Op::Source
                | Op::SourceExtension
                | Op::Name
                | Op::MemberName
                | Op::String
                | Op::ModuleProcessed,
                _,
            ) => {}
            (Op::Decorate, [id, d, rest @ ..]) => {
                if decorations.keep(*id, None, *d, rest)? {
                    annotations.extend_from_slice(i.words);
                }
            }
            (Op::MemberDecorate, [id, m, d, rest @ ..]) => {
                if decorations.keep(*id, Some(*m), *d, rest)? {
                    annotations.extend_from_slice(i.words);
                }
            }
            (Op::TypeVoid, [_])
            | (Op::TypeFunction, [_, _])
            | (Op::TypeBool, [_])
            | (Op::TypeInt, [_, 32, 0..=1])
            | (Op::TypeFloat, [_, 32])
            | (Op::TypeVector, [_, _, 2..=4])
            | (Op::TypeMatrix, [_, _, 2..=4])
            | (Op::TypeStruct, [_, _, ..])
            | (Op::TypeArray, [_, _, _])
            | (Op::TypeRuntimeArray, [_, _])
            | (Op::TypeImage, [_, _, _, _, _, _, _, _])
            | (Op::TypeSampler, [_])
            | (Op::TypeSampledImage, [_, _]) => {
                define(a[0])?;
                if op == Op::TypeFloat {
                    scalars.insert(a[0], Scalar::F32);
                } else if op == Op::TypeInt {
                    scalars.insert(a[0], if a[2] == 1 { Scalar::I32 } else { Scalar::U32 });
                }
                // Bound aggregate expansion and the importer's layout arithmetic.
                let (n, depth) = match op {
                    Op::TypeStruct => {
                        name(&mut names, a[0]);
                        let mut n = 1;
                        let mut depth = 1;
                        for member in &a[1..] {
                            let (count, level) = size(member)?;
                            n += count;
                            depth = depth.max(level + 1);
                        }
                        (n, depth)
                    }
                    Op::TypeArray => {
                        let (n, depth) = size(&a[1])?;
                        let count = *constants
                            .get(&a[2])
                            .ok_or_else(|| unsupported("array length"))?;
                        (n * u64::from(count), depth + 1)
                    }
                    Op::TypeRuntimeArray => {
                        let (n, depth) = size(&a[1])?;
                        (n, depth + 1)
                    }
                    Op::TypeMatrix | Op::TypeVector => {
                        let (n, depth) = size(&a[1])?;
                        (n * u64::from(a[2]), depth + 1)
                    }
                    Op::TypeBool => {
                        once(&mut bool_ty, a[0])?;
                        (1, 1)
                    }
                    _ => (1, 1),
                };
                if !(1..=4096).contains(&n) || depth > 32 {
                    return Err(unsupported("aggregate size or nesting"));
                }
                sizes.insert(a[0], (n, depth));
                // Naga requires a concrete storage image format; substitute a matching
                // scalar-class carrier for formatless 2D storage images (Metal views
                // supply the real pixel format at bind time).
                if op == Op::TypeImage && a[6] == 2 && a[7] == 0 {
                    let mut patched = i.words.to_vec();
                    let fmt = match scalars.get(&a[1]) {
                        Some(Scalar::F32) => spirv::ImageFormat::Rgba32f as u32,
                        Some(Scalar::I32) => spirv::ImageFormat::Rgba32i as u32,
                        Some(Scalar::U32) => spirv::ImageFormat::Rgba32ui as u32,
                        None => return Err(unsupported("formatless storage image scalar")),
                    };
                    patched[8] = fmt;
                    declarations.extend_from_slice(&patched);
                } else {
                    declarations.extend_from_slice(i.words);
                }
            }
            (Op::TypePointer, [id, s, ty]) => {
                define(*id)?;
                put(&mut declarations, op, &[*id, private(class(*s)?), *ty]);
            }
            (Op::Constant | Op::SpecConstant, [ty, id, bits]) => {
                define(*id)?;
                let mut value = *bits;
                if op == Op::SpecConstant {
                    let key = decorations
                        .spec
                        .remove(id)
                        .ok_or_else(|| unsupported("unnumbered specialization"))?;
                    value = overrides.remove(&key).unwrap_or(value);
                    if specs.insert(key, value).is_some() {
                        return Err(unsupported("shared SpecId"));
                    }
                }
                constants.insert(*id, value);
                put(&mut declarations, Op::Constant, &[*ty, *id, value]);
            }
            (Op::ConstantComposite, [_, id, _, ..])
            | (Op::ConstantTrue | Op::ConstantFalse | Op::ConstantNull | Op::Undef, [_, id]) => {
                define(*id)?;
                declarations.extend_from_slice(i.words);
            }
            (Op::Variable, [ty, id, s]) => {
                define(*id)?;
                let s = class(*s)?;
                if s == S::Function
                    || ((matches!(s, S::Input | S::Output) || stage.words[1] >= 0x10400)
                        && !interface.contains(id))
                {
                    return Err(invalid(
                        "variable missing from entry interface or wrong scope",
                    ));
                }
                storage.insert(*id, s);
                name(&mut names, *id);
                put(&mut declarations, op, &[*ty, *id, private(s)]);
            }
            (Op::Function, [_, id, 0, _]) if *id == entry_id => {
                define(*id)?;
                function = true;
                body.extend_from_slice(i.words);
            }
            _ => return Err(unsupported(format!("Op{op:?} or operands"))),
        }
    }
    if !done
        || !memory
        || !capability
        || !overrides.is_empty()
        || !decorations.spec.is_empty()
        || !interface.iter().all(|id| storage.contains_key(id))
        || !decorations.seen.iter().all(|(id, _, _)| defs.contains(id))
    {
        return Err(invalid(
            "module, entry interface, decorations or specialization",
        ));
    }
    types::check(&insts)?;
    if source == Source::Geometry {
        let boolean = bool_ty.unwrap_or_else(|| {
            put(&mut declarations, Op::TypeBool, &[bound + 4]);
            bound + 4
        });
        put(&mut declarations, Op::ConstantTrue, &[boolean, truth]);
        put(
            &mut declarations,
            Op::TypePointer,
            &[pointer, S::Private as u32, boolean],
        );
        for marker in [emit, end] {
            name(&mut names, marker);
            put(
                &mut declarations,
                Op::Variable,
                &[pointer, marker, S::Private as u32],
            );
        }
    }
    let options = naga::front::spv::Options {
        adjust_coordinate_space: false,
        ..Default::default()
    };
    let mut words: Vec<u32> = [header, names, annotations, declarations, body]
        .into_iter()
        .flatten()
        .collect();
    let split = crate::spirv_metal::spv::combined::lower(&mut words, [])
        .map_err(|e| unsupported(format!("SPIR-V combined image split: {e}")))?;
    let ir = naga::front::spv::Frontend::new(words.into_iter(), &options)
        .parse()
        .map_err(|e| unsupported(format!("SPIR-V body import: {e}")))?;
    let info = Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&ir)
        .map_err(|e| invalid(format!("body validation: {e:?}")))?;
    let (function, f) = ir
        .functions
        .iter()
        .next()
        .ok_or_else(|| invalid("missing body"))?;
    if ir.functions.len() != 1 || f.result.is_some() || !f.arguments.is_empty() {
        return Err(unsupported("expected one void function without parameters"));
    }
    let original: Vec<_> = stage.words.iter().flat_map(|w| w.to_le_bytes()).collect();
    Ok(Module {
        ir,
        info,
        function,
        storage,
        split,
        emit,
        end,
        attrs: decorations.attrs,
        modes: execution.finish(source)?,
        stage: StageInfo {
            stage: source,
            entry: stage.entry.into(),
            module_sha256: digest(&original),
            specialization: specs.into_iter().collect(),
            inputs: vec![],
            outputs: vec![],
        },
    })
}
