//! Decode the graph instruction stream itself. Entry interface order,
//! graph input/output indices and GraphConstantID are separate namespaces.

use super::*;
use crate::vulkan_shader::instructions;
use spirv::{Capability as C, Decoration as D, Op, StorageClass};
use Element::*;

#[derive(Debug)]
enum Type {
    Bool,
    Scalar(Element),
    Array { element: u32, len: u32 },
    Tensor { element: u32, shape: Shape },
    Pointer(u32),
    Graph { inputs: usize, types: Vec<u32> },
}

enum Value {
    Bool(bool),
    Scalar(u32),
    Bits(Vec<u32>),
    External(u32),
    Computed,
}

#[derive(Default)]
struct Table {
    ids: BTreeSet<u32>,
    types: BTreeMap<u32, Type>,
    values: BTreeMap<u32, (u32, Value)>,
    variables: BTreeMap<u32, u32>,
    sets: BTreeMap<u32, u32>,
    bindings: BTreeMap<u32, u32>,
    constants: BTreeSet<u32>,
}

fn literal(words: &[u32], s: &str) -> bool {
    words.len() == s.len() / 4 + 1
        && words.iter().flat_map(|n| n.to_le_bytes()).eq(s
            .bytes()
            .chain(std::iter::repeat_n(0, words.len() * 4 - s.len())))
}

impl Table {
    fn define(&mut self, id: u32, bound: u32) -> Result<()> {
        if id == 0 || id >= bound || !self.ids.insert(id) {
            return Err(invalid(format!("invalid or duplicate definition %{id}")));
        }
        Ok(())
    }

    fn ty(&self, id: u32) -> Result<&Type> {
        self.types
            .get(&id)
            .ok_or_else(|| invalid(format!("unknown type %{id}")))
    }

    fn scalar(&self, id: u32) -> Result<Element> {
        match self.ty(id)? {
            Type::Scalar(s) => Ok(*s),
            _ => Err(invalid("expected numeric scalar type")),
        }
    }

    fn shape(&self, id: u32) -> Result<&Shape> {
        match self.ty(id)? {
            Type::Tensor { shape, .. } => Ok(shape),
            _ => Err(unsupported("expected a statically shaped tensor")),
        }
    }

    fn value(&self, id: u32) -> Result<&(u32, Value)> {
        self.values
            .get(&id)
            .ok_or_else(|| invalid(format!("unknown value %{id}")))
    }

    fn uint(&self, id: u32) -> Result<u32> {
        match self.value(id)? {
            (ty, Value::Scalar(n)) if self.scalar(*ty)? == I32 => Ok(*n),
            _ => Err(invalid("expected constant OpTypeInt 32 0")),
        }
    }

    fn boolean(&self, id: u32) -> Result<bool> {
        match self.value(id)? {
            (.., Value::Bool(v)) => Ok(*v),
            _ => Err(invalid("expected Boolean constant")),
        }
    }

    fn elements(&self, id: u32, element: Element) -> Result<&[u32]> {
        let (ty, value) = self.value(id)?;
        let shape = self.shape(*ty)?;
        if shape.element != element || shape.dimensions.len() != 1 {
            return Err(invalid(format!("wrong attribute type or rank at %{id}")));
        }
        match value {
            Value::Bits(bits) => Ok(bits),
            _ => Err(unsupported(format!(
                "attribute %{id} needs inline constant data"
            ))),
        }
    }

    fn attr<const N: usize>(&self, id: u32) -> Result<[u32; N]> {
        self.elements(id, I32)?
            .try_into()
            .map_err(|_| invalid(format!("expected {N} attribute elements")))
    }

    fn zero_point(&self, id: u32, element: Element, unsigned: bool) -> Result<i32> {
        let &[bits] = self.elements(id, element)? else {
            return Err(invalid("zero point must have one element"));
        };
        Ok(match element {
            F32 if f32::from_bits(bits) == 0.0 => 0,
            F32 => return Err(invalid("nonzero float zero point")),
            I8 if !unsigned => bits as i8 as i32,
            I16 if !unsigned => bits as i16 as i32,
            _ => bits as i32,
        })
    }

    fn composite(&self, ty: u32, parts: &[u32]) -> Result<Value> {
        let (element, len) = match self.ty(ty)? {
            Type::Array { element, len } => (*element, *len),
            Type::Tensor { element, shape } => (*element, shape.elements()?),
            _ => return Err(unsupported("non-array/tensor composite")),
        };
        if parts.len() != len as usize {
            return Err(invalid("constant composite size"));
        }
        let mut bits = Vec::with_capacity(parts.len());
        for &id in parts {
            match self.value(id)? {
                (t, Value::Scalar(v)) if *t == element => bits.push(*v),
                _ => return Err(invalid("composite element type or value")),
            }
        }
        Ok(Value::Bits(bits))
    }

    fn tensor_type(&self, element: u32, rank: u32, shape: u32) -> Result<Type> {
        let rank = self.uint(rank)?;
        let (ty, Value::Bits(dimensions)) = self.value(shape)? else {
            return Err(invalid("non-constant shape"));
        };
        match self.ty(*ty)? {
            Type::Array { element, len } if *len == rank && self.scalar(*element)? == I32 => (),
            _ => return Err(invalid("shape must be a rank-sized integer array")),
        }
        let shape = Shape {
            element: self.scalar(element)?,
            dimensions: dimensions.clone(),
        };
        shape.bytes()?;
        Ok(Type::Tensor { element, shape })
    }

    fn variable(&self, id: u32, ty: u32, index: u32, input: bool) -> Result<Storage> {
        if self.variables.get(&id) != Some(&ty) {
            return Err(invalid(format!("interface variable %{id} type mismatch")));
        }
        let set = *self
            .sets
            .get(&id)
            .ok_or_else(|| invalid("missing DescriptorSet"))?;
        let binding = *self
            .bindings
            .get(&id)
            .ok_or_else(|| invalid("missing Binding"))?;
        Ok(if input {
            Storage::Input {
                index,
                variable_id: id,
                set,
                binding,
            }
        } else {
            Storage::Output {
                index,
                variable_id: id,
                set,
                binding,
            }
        })
    }

    fn tensor(&self, ty: u32, storage: Storage) -> Result<Tensor> {
        let shape = self.shape(ty)?.clone();
        Ok(Tensor {
            bytes: shape.bytes()?,
            shape,
            storage,
        })
    }

    fn operand(&self, plan: &mut Interface, id: u32) -> Result<()> {
        if plan.tensors.contains_key(&id) {
            return Ok(());
        }
        let (ty, value) = self.value(id)?;
        let storage = match value {
            Value::External(n) => Storage::GraphConstant { constant_id: *n },
            Value::Bits(bits) => Storage::Literal { bits: bits.clone() },
            _ => return Err(invalid(format!("not a defined tensor operand %{id}"))),
        };
        plan.tensors.insert(id, self.tensor(*ty, storage)?);
        Ok(())
    }

    fn op(&self, number: u32, args: &[u32], out: u32) -> Result<(Operation, Vec<u32>)> {
        let element = self.shape(out)?.element;
        let input_type = |id| self.shape(self.value(id)?.0).map(|s| s.element);
        // SPIRV-Registry extended/TOSA.001000.1. Attributes precede inputs.
        match (number, args) {
            (1, &[kernel, stride, pad, acc, input, iz, oz]) => {
                if element != F32 || self.uint(acc)? != 3 {
                    return Err(unsupported("AVG_POOL2D needs FP32 accumulation"));
                }
                self.zero_point(iz, F32, false)?;
                self.zero_point(oz, F32, false)?;
                Ok((
                    Operation::AvgPool {
                        kernel: self.attr(kernel)?,
                        stride: self.attr(stride)?,
                        pad: self.attr(pad)?,
                    },
                    vec![input],
                ))
            }
            (2, &[pad, stride, dilation, acc, local, input, weight, bias, iz, wz]) => {
                if !matches!((element, self.uint(acc)?), (I32, 1) | (F32, 3)) {
                    return Err(unsupported("CONV2D accumulator"));
                }
                Ok((
                    Operation::Conv {
                        pad: self.attr(pad)?,
                        stride: self.attr(stride)?,
                        dilation: self.attr(dilation)?,
                        local_bound: self.boolean(local)?,
                        input_zp: self.zero_point(iz, input_type(input)?, false)?,
                        weight_zp: self.zero_point(wz, input_type(weight)?, false)?,
                    },
                    vec![input, weight, bias],
                ))
            }
            (64, &[input]) => Ok((Operation::Cast, vec![input])),
            (65, &[scale, mode, channel, iu, ou, input, mul, shift, iz, oz]) => {
                let scale32 = self.boolean(scale)?;
                let rounding = match self.uint(mode)? {
                    1 => Rounding::Single,
                    3 => Rounding::Double,
                    _ => return Err(unsupported("RESCALE rounding mode")),
                };
                let input_unsigned = self.boolean(iu)?;
                let output_unsigned = self.boolean(ou)?;
                Ok((
                    Operation::Rescale {
                        scale32,
                        rounding,
                        per_channel: self.boolean(channel)?,
                        input_unsigned,
                        output_unsigned,
                        multiplier: self
                            .elements(mul, if scale32 { I32 } else { I16 })?
                            .iter()
                            .map(|&v| v as i32)
                            .collect(),
                        shift: self.elements(shift, I8)?.iter().map(|&v| v as u8).collect(),
                        input_zp: self.zero_point(iz, input_type(input)?, input_unsigned)?,
                        output_zp: self.zero_point(oz, element, output_unsigned)?,
                    },
                    vec![input],
                ))
            }
            (1 | 2 | 64 | 65, _) => Err(invalid(format!(
                "wrong operand count for TOSA instruction {number}"
            ))),
            _ => Err(unsupported(format!("TOSA instruction {number}"))),
        }
    }
}

#[derive(PartialEq)]
enum Phase {
    Declarations,
    Inputs,
    Body,
    Outputs,
    End,
}

pub(super) fn graph(stage: &Stage<'_>) -> Result<Interface> {
    let words = stage.words;
    let mut t = Table::default();
    let mut phase = Phase::Declarations;
    let mut caps = BTreeSet::new();
    let (mut ext_tensor, mut ext_graph, mut memory) = (false, false, false);
    let mut tosa = None;
    let mut entry = None;
    let mut interface: Vec<(u32, Storage, bool)> = Vec::new();
    let mut split = 0;
    let mut plan = Interface {
        schema: SCHEMA.into(),
        source_sha256: digest(
            &words
                .iter()
                .flat_map(|w| w.to_le_bytes())
                .collect::<Vec<_>>(),
        ),
        entry: stage.entry.into(),
        graph_id: 0,
        layout: LAYOUT.into(),
        arithmetic: MATH.into(),
        execution: contract(),
        tensors: BTreeMap::new(),
        dispatches: Vec::new(),
    };
    for inst in instructions(words)? {
        let op = inst.op.ok_or_else(|| unsupported("unknown opcode"))?;
        let a = inst.args();
        if matches!(
            op,
            Op::Nop
                | Op::Name
                | Op::MemberName
                | Op::Source
                | Op::SourceExtension
                | Op::SourceContinued
                | Op::ModuleProcessed
                | Op::Line
                | Op::NoLine
        ) {
            continue;
        }
        if phase != Phase::Declarations {
            match (op, a) {
                (Op::GraphInputARM, &[ty, id, index]) if phase == Phase::Inputs => {
                    t.define(id, words[3])?;
                    let i = t.uint(index)? as usize;
                    if i >= split || interface[i].0 != ty || interface[i].2 {
                        return Err(invalid("input index, type or duplicate"));
                    }
                    interface[i].2 = true;
                    plan.tensors
                        .insert(id, t.tensor(ty, interface[i].1.clone())?);
                    t.values.insert(id, (ty, Value::Computed));
                }
                (Op::ExtInst, [ty, id, set, n, args @ ..])
                    if matches!(phase, Phase::Inputs | Phase::Body) =>
                {
                    phase = Phase::Body;
                    if Some(*set) != tosa {
                        return Err(unsupported("unrecognized graph instruction set"));
                    }
                    t.define(*id, words[3])?;
                    let (operation, mut buffers) = t.op(*n, args, *ty)?;
                    for &operand in &buffers {
                        t.operand(&mut plan, operand)?;
                    }
                    buffers.push(*id);
                    plan.tensors.insert(*id, t.tensor(*ty, Storage::Temporary)?);
                    t.values.insert(*id, (*ty, Value::Computed));
                    plan.dispatches.push(Dispatch {
                        function: String::new(),
                        operation,
                        buffers,
                        threads_x: 0,
                        unpredictable_flag_buffer: None,
                    });
                }
                (Op::GraphSetOutputARM, &[id, index])
                    if matches!(phase, Phase::Body | Phase::Outputs) =>
                {
                    phase = Phase::Outputs;
                    let i = split + t.uint(index)? as usize;
                    let Some((ty, storage, assigned)) = interface.get_mut(i) else {
                        return Err(invalid("output index"));
                    };
                    if t.value(id)?.0 != *ty || *assigned {
                        return Err(invalid("output type or duplicate"));
                    }
                    let output = plan
                        .tensors
                        .get_mut(&id)
                        .ok_or_else(|| unsupported("direct constant output"))?;
                    if output.storage != Storage::Temporary {
                        return Err(unsupported("direct input or aliased graph output"));
                    }
                    output.storage = storage.clone();
                    *assigned = true;
                }
                (Op::GraphEndARM, []) if phase == Phase::Outputs => phase = Phase::End,
                _ => {
                    return Err(unsupported(format!(
                        "unexpected graph body instruction {op:?} or operands"
                    )))
                }
            }
            continue;
        }
        match (op, a) {
            (Op::Capability, &[n])
                if matches!(
                    C::from_u32(n),
                    Some(C::Shader | C::TensorsARM | C::GraphARM | C::Int8 | C::Int16)
                ) =>
            {
                caps.insert(n);
            }
            (Op::Extension, s) if literal(s, "SPV_ARM_tensors") => ext_tensor = true,
            (Op::Extension, s) if literal(s, "SPV_ARM_graph") => ext_graph = true,
            (Op::MemoryModel, [0, 1]) if !memory => memory = true,
            (Op::ExtInstImport, [id, s @ ..]) if literal(s, "TOSA.001000.1") && tosa.is_none() => {
                t.define(*id, words[3])?;
                tosa = Some(*id);
            }
            (Op::String, [id, ..]) => t.define(*id, words[3])?,
            (Op::Decorate, &[id, kind, n]) => {
                let map = match D::from_u32(kind) {
                    Some(D::DescriptorSet) => &mut t.sets,
                    Some(D::Binding) => &mut t.bindings,
                    _ => return Err(unsupported("graph decoration")),
                };
                if map.insert(id, n).is_some() {
                    return Err(invalid("duplicate descriptor decoration"));
                }
            }
            (Op::GraphEntryPointARM, [id, tail @ ..]) if entry.is_none() => {
                // program::entries checked the exact, padded name and uniqueness.
                entry = Some((*id, tail[stage.entry.len() / 4 + 1..].to_vec()));
            }
            (Op::GraphARM, &[ty, id]) => {
                t.define(id, words[3])?;
                let (graph, variables) =
                    entry.take().ok_or_else(|| invalid("missing graph entry"))?;
                let Type::Graph { inputs, types } = t.ty(ty)? else {
                    return Err(invalid("expected graph signature"));
                };
                if id != graph || variables.len() != types.len() || *inputs >= types.len() {
                    return Err(invalid("graph identity or interface arity"));
                }
                split = *inputs;
                for (i, (&var, &ty)) in variables.iter().zip(types).enumerate() {
                    let idx = if i < split { i } else { i - split };
                    interface.push((ty, t.variable(var, ty, idx as u32, i < split)?, false));
                }
                plan.graph_id = id;
                phase = Phase::Inputs;
            }
            (Op::Variable, &[ptr, id, sc]) if sc == StorageClass::UniformConstant as u32 => {
                t.define(id, words[3])?;
                let Type::Pointer(ty) = *t.ty(ptr)? else {
                    return Err(invalid("expected tensor pointer"));
                };
                t.variables.insert(id, ty);
            }
            (op, [id, args @ ..]) if op.is_type() => {
                t.define(*id, words[3])?;
                let ty = match (op, args) {
                    (Op::TypeBool, []) => Type::Bool,
                    (Op::TypeFloat, [32]) => Type::Scalar(F32),
                    (Op::TypeInt, [32, 0]) => Type::Scalar(I32),
                    (Op::TypeInt, [8, 0]) if caps.contains(&(C::Int8 as u32)) => Type::Scalar(I8),
                    (Op::TypeInt, [16, 0]) if caps.contains(&(C::Int16 as u32)) => {
                        Type::Scalar(I16)
                    }
                    (Op::TypeArray, &[element, n]) => Type::Array {
                        element,
                        len: t.uint(n)?,
                    },
                    (Op::TypeTensorARM, &[el, rank, shape]) => t.tensor_type(el, rank, shape)?,
                    (Op::TypePointer, &[sc, ty]) if sc == StorageClass::UniformConstant as u32 => {
                        t.shape(ty)?;
                        Type::Pointer(ty)
                    }
                    (Op::TypeGraphARM, [n, types @ ..]) => {
                        for &ty in types {
                            t.shape(ty)?;
                        }
                        Type::Graph {
                            inputs: *n as usize,
                            types: types.to_vec(),
                        }
                    }
                    _ => return Err(unsupported(format!("type {op:?} {args:?}"))),
                };
                t.types.insert(*id, ty);
            }
            (op, [ty, id, args @ ..]) if op.is_constant() || op == Op::GraphConstantARM => {
                t.define(*id, words[3])?;
                let value = match (op, args) {
                    (Op::ConstantTrue | Op::ConstantFalse, [])
                        if matches!(t.ty(*ty)?, Type::Bool) =>
                    {
                        Value::Bool(op == Op::ConstantTrue)
                    }
                    (Op::Constant, &[v]) if t.scalar(*ty)?.fits(v) => Value::Scalar(v),
                    (Op::ConstantComposite, parts) => t.composite(*ty, parts)?,
                    (Op::GraphConstantARM, &[constant]) => {
                        t.shape(*ty)?;
                        if !t.constants.insert(constant) {
                            return Err(invalid("duplicate GraphConstantID"));
                        }
                        Value::External(constant)
                    }
                    _ => {
                        return Err(unsupported(format!(
                            "constant {op:?} or literal representation"
                        )))
                    }
                };
                t.values.insert(*id, (*ty, value));
            }
            _ => return Err(unsupported(format!("declaration {op:?} or operands"))),
        }
    }
    if phase != Phase::End
        || !memory
        || !ext_tensor
        || !ext_graph
        || tosa.is_none()
        || [C::Shader, C::TensorsARM, C::GraphARM]
            .iter()
            .any(|c| !caps.contains(&(*c as u32)))
        || interface.iter().any(|(_, _, assigned)| !*assigned)
        || t.sets
            .keys()
            .chain(t.bindings.keys())
            .any(|id| !t.variables.contains_key(id))
    {
        return Err(invalid("incomplete declarations, graph or interface"));
    }
    Ok(plan)
}
