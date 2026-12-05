//! SPV_KHR_physical_storage_buffer on Metal. Keep ordinary descriptors and
//! stage interfaces in the common compiler. Lower physical values to ulong,
//! walk the original memory layouts, and link only typed scalar dereferences
//! into the selected Metal entry. Vulkan environment validation of the
//! original remains a caller obligation, as for the rest of this importer.

mod arithmetic;
mod contract;
mod emit;
mod layout;
mod transfer;

pub use contract::*;

use super::super::{
    spv::{edit::string, instructions},
    unsupported, MAX_ID_BOUND,
};
use super::{Extension, ExtensionOutput};
use crate::Error;
use layout::{Schema, View};
use spirv::{Decoration as D, Op};
use std::collections::BTreeMap;

const PHYSICAL: u32 = spirv::StorageClass::PhysicalStorageBuffer as u32;
const MODEL: u32 = spirv::AddressingModel::PhysicalStorageBuffer64 as u32;
const CAP: u32 = spirv::Capability::PhysicalStorageBufferAddresses as u32;

fn invalid(reason: impl std::fmt::Display) -> Error {
    Error::InvalidInput(format!("SPIR-V physical storage: {reason}"))
}

fn push(dst: &mut Vec<u32>, op: Op, args: &[u32]) {
    dst.push(((args.len() as u32 + 1) << 16) | op as u32);
    dst.extend_from_slice(args);
}

fn string_words(s: &str) -> Vec<u32> {
    let mut bytes = s.as_bytes().to_vec();
    bytes.resize((bytes.len() + 1).next_multiple_of(4), 0);
    bytes
        .chunks_exact(4)
        .map(|b| u32::from_le_bytes(b.try_into().unwrap()))
        .collect()
}

struct Builder<'a> {
    schema: Schema<'a>,
    next: u32,
    void: u32,
    address: u32,
    ints: BTreeMap<(u32, bool), u32>,
    signatures: BTreeMap<Vec<u32>, u32>,
    literals: BTreeMap<u64, u32>,
    views: BTreeMap<u32, View>,
    function: Option<(u32, usize)>,
    names: Vec<u32>,
    declarations: Vec<u32>,
    functions: Vec<u32>,
    code: Vec<u32>,
    output: emit::Physical,
}

impl<'a> Builder<'a> {
    fn new(schema: Schema<'a>, bound: u32) -> Result<Self, Error> {
        let mut ints = BTreeMap::new();
        let mut void = None;
        for (&ty, &(op, args)) in &schema.types {
            match (op, args) {
                (Op::TypeVoid, []) => void = Some(ty),
                (Op::TypeInt, [bits, sign @ (0 | 1)]) => {
                    ints.insert((*bits, *sign != 0), ty);
                }
                _ => {}
            }
        }
        let mut this = Self {
            schema,
            next: bound,
            void: void.ok_or_else(|| invalid("missing void type"))?,
            address: 0,
            ints,
            signatures: BTreeMap::new(),
            literals: BTreeMap::new(),
            views: BTreeMap::new(),
            function: None,
            names: Vec::new(),
            declarations: Vec::new(),
            functions: Vec::new(),
            code: Vec::new(),
            output: emit::Physical::default(),
        };
        // Declare the address type before even a forward-referencing struct.
        this.address = if let Some(&ty) = this.ints.get(&(64, false)) {
            ty
        } else {
            this.id()?
        };
        this.ints.insert((64, false), this.address);
        for (&id, &(op, args)) in &this.schema.types {
            if op == Op::TypeFunction {
                let signature = args.iter().map(|&ty| this.lowered(ty)).collect();
                this.signatures.entry(signature).or_insert(id);
            }
        }
        Ok(this)
    }

    fn id(&mut self) -> Result<u32, Error> {
        if self.next >= MAX_ID_BOUND {
            return Err(unsupported("no SPIR-V IDs left for physical lowering"));
        }
        let id = self.next;
        self.next += 1;
        Ok(id)
    }

    fn int(&mut self, bits: u32, signed: bool) -> Result<u32, Error> {
        if let Some(&ty) = self.ints.get(&(bits, signed)) {
            return Ok(ty);
        }
        let ty = self.id()?;
        push(
            &mut self.declarations,
            Op::TypeInt,
            &[ty, bits, signed.into()],
        );
        self.ints.insert((bits, signed), ty);
        Ok(ty)
    }

    fn literal(&mut self, value: u64) -> Result<u32, Error> {
        if let Some(&id) = self.literals.get(&value) {
            return Ok(id);
        }
        let id = self.id()?;
        push(
            &mut self.declarations,
            Op::Constant,
            &[self.address, id, value as u32, (value >> 32) as u32],
        );
        self.literals.insert(value, id);
        Ok(id)
    }

    fn lowered(&self, ty: u32) -> u32 {
        if self.schema.physical.contains_key(&ty) {
            self.address
        } else {
            ty
        }
    }

    fn result(&mut self, op: Op, ty: u32, id: u32, operands: &[u32]) {
        self.code
            .extend([((operands.len() as u32 + 3) << 16) | op as u32, ty, id]);
        self.code.extend_from_slice(operands);
    }

    fn expr(&mut self, op: Op, ty: u32, operands: &[u32]) -> Result<u32, Error> {
        let id = self.id()?;
        self.result(op, ty, id, operands);
        Ok(id)
    }

    fn physical_value(&self, id: u32) -> bool {
        self.schema
            .values
            .get(&id)
            .is_some_and(|ty| self.schema.physical.contains_key(ty))
    }

    fn check_value(&self, id: u32, ty: u32) -> Result<(), Error> {
        if self.schema.value(id)? != ty {
            return Err(invalid(format!("expected value %{id} to have type %{ty}")));
        }
        Ok(())
    }

    // Check the original function boundary before several unrelated pointer
    // types and the u64 type collapse to the same representation.
    fn check_signature(&mut self, op: Op, args: &[u32]) -> Result<(), Error> {
        let bad = || invalid(format!("mismatched {op:?} signature"));
        match (op, args) {
            (Op::Function, [ty, id, _, _]) => {
                if self.schema.signature(*id)?.0 != *ty || self.function.replace((*id, 0)).is_some()
                {
                    return Err(bad());
                }
            }
            (Op::FunctionParameter, [ty, _]) => {
                let (id, i) = self.function.as_mut().ok_or_else(bad)?;
                if self.schema.signature(*id)?.1.get(*i) != Some(ty) {
                    return Err(bad());
                }
                *i += 1;
            }
            (Op::FunctionEnd, []) => {
                let (id, count) = self.function.take().ok_or_else(bad)?;
                if self.schema.signature(id)?.1.len() != count {
                    return Err(bad());
                }
            }
            (Op::FunctionCall, [ty, _, id, operands @ ..]) => {
                let (result, params) = self.schema.signature(*id)?;
                if *ty != result || operands.len() != params.len() {
                    return Err(bad());
                }
                for (&operand, &param) in operands.iter().zip(params) {
                    self.check_value(operand, param)?;
                }
            }
            (Op::ReturnValue, [id]) => {
                let (function, _) = self.function.ok_or_else(bad)?;
                self.check_value(*id, self.schema.signature(function)?.0)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn instruction(&mut self, op: Op, w: &[u32]) -> Result<(), Error> {
        let bad = || invalid(format!("malformed {op:?}"));
        self.check_signature(op, &w[1..])?;
        match (op, &w[1..]) {
            (
                Op::AccessChain
                | Op::InBoundsAccessChain
                | Op::PtrAccessChain
                | Op::InBoundsPtrAccessChain,
                [ty, result, base, indices @ ..],
            ) if self.physical_value(*base) || self.schema.physical.contains_key(ty) => {
                return self.chain(op, *ty, *result, *base, indices)
            }
            (Op::ConvertPtrToU | Op::ConvertUToPtr, [ty, id, value]) => {
                return self.convert(op, *ty, *id, *value)
            }
            (Op::Bitcast, [ty, id, value])
                if self.schema.physical.contains_key(ty) || self.physical_value(*value) =>
            {
                return self.convert(op, *ty, *id, *value)
            }
            (Op::Load, [ty, id, ptr, memory @ ..]) => {
                if self.physical_value(*ptr) {
                    return self.transfer(*ptr, *id, Direction::Read, memory);
                }
                if self.schema.pointer(*ptr)?.1 != *ty {
                    return Err(bad());
                }
            }
            (Op::Store, [ptr, value, memory @ ..]) => {
                if self.physical_value(*ptr) {
                    return self.transfer(*ptr, *value, Direction::Write, memory);
                }
                self.check_value(*value, self.schema.pointer(*ptr)?.1)?;
            }
            (Op::CopyMemory | Op::CopyMemorySized, [dst, src, ..])
                if self.physical_value(*dst) || self.physical_value(*src) =>
            {
                return Err(unsupported("physical memory copy with independent layouts"))
            }
            (Op::ArrayLength, [_, _, ptr, ..]) if self.physical_value(*ptr) => {
                return Err(unsupported("physical address carries no array length"))
            }
            (Op::AtomicStore | Op::AtomicFlagClear, [ptr, ..]) if self.physical_value(*ptr) => {
                return Err(unsupported("physical atomic store"))
            }
            (
                Op::AtomicLoad
                | Op::AtomicExchange
                | Op::AtomicCompareExchange
                | Op::AtomicCompareExchangeWeak
                | Op::AtomicIIncrement
                | Op::AtomicIDecrement
                | Op::AtomicIAdd
                | Op::AtomicISub
                | Op::AtomicSMin
                | Op::AtomicUMin
                | Op::AtomicSMax
                | Op::AtomicUMax
                | Op::AtomicAnd
                | Op::AtomicOr
                | Op::AtomicXor
                | Op::AtomicFlagTestAndSet
                | Op::AtomicFAddEXT
                | Op::AtomicFMinEXT
                | Op::AtomicFMaxEXT,
                [_, _, ptr, ..],
            ) if self.physical_value(*ptr) => return Err(unsupported("physical atomic operation")),
            (Op::CopyObject, [ty, id, value])
                if self.schema.physical.contains_key(ty) || self.physical_value(*value) =>
            {
                self.check_value(*value, *ty)?;
                self.views.insert(*id, self.view(*value)?);
            }
            (Op::Select, [ty, _, _, a, b])
                if self.schema.physical.contains_key(ty)
                    || self.physical_value(*a)
                    || self.physical_value(*b) =>
            {
                self.check_value(*a, *ty)?;
                self.check_value(*b, *ty)?;
            }
            (Op::Phi, [ty, _, incoming @ ..]) => {
                if incoming.is_empty() || incoming.len() % 2 != 0 {
                    return Err(bad());
                }
                for pair in incoming.chunks_exact(2) {
                    self.check_value(pair[0], *ty)?;
                }
            }
            (Op::Variable, [_, _, PHYSICAL, ..]) => return Err(bad()),
            _ => {}
        }
        // Remap only actual result-type operands. In particular, a label,
        // switch literal or composite index equal to a pointer type ID must
        // never be rewritten. Unsupported pointer producers fail closed.
        if let [_, ty, id, tail @ ..] = w {
            if self.schema.physical.contains_key(ty) && self.schema.values.get(id) == Some(ty) {
                if !matches!(
                    op,
                    Op::Function
                        | Op::FunctionParameter
                        | Op::FunctionCall
                        | Op::Load
                        | Op::CompositeExtract
                        | Op::CopyObject
                        | Op::Select
                        | Op::Phi
                ) {
                    return Err(unsupported(format!("physical pointer result of {op:?}")));
                }
                self.result(op, self.address, *id, tail);
                return Ok(());
            }
        }
        self.code.extend_from_slice(w);
        Ok(())
    }

    fn declaration(&mut self, dst: &mut Vec<u32>, op: Op, w: &[u32]) -> Result<(), Error> {
        let physical = &self.schema.physical;
        match (op, &w[1..]) {
            (Op::TypeInt, [id, 64, 0]) if *id == self.address => {}
            (Op::TypePointer, [_, PHYSICAL, _]) | (Op::TypeForwardPointer, [_, PHYSICAL]) => {}
            (Op::TypePointer, [id, space, base]) => {
                push(dst, op, &[*id, *space, self.lowered(*base)])
            }
            (Op::TypeFunction | Op::TypeStruct, [_, ..]) => {
                dst.extend_from_slice(&w[..2]);
                dst.extend(w[2..].iter().map(|&ty| self.lowered(ty)));
            }
            (Op::TypeRuntimeArray, [id, base]) => push(dst, op, &[*id, self.lowered(*base)]),
            (Op::TypeArray, [id, base, count]) => {
                push(dst, op, &[*id, self.lowered(*base), *count])
            }
            (Op::Name, [id, ..]) if physical.contains_key(id) => {}
            (Op::Decorate, [id, d, ..]) if physical.contains_key(id) => {
                if D::from_u32(*d) != Some(D::ArrayStride) || w.len() != 4 {
                    return Err(unsupported(format!("physical pointer type decoration {d}")));
                }
            }
            (Op::Decorate, [id, d])
                if matches!(
                    D::from_u32(*d),
                    Some(D::RestrictPointer | D::AliasedPointer)
                ) =>
            {
                // The generated byte transfers make no no-alias assumption.
                if !self.schema.holds_pointer(*id)? {
                    return Err(invalid(
                        "pointer alias decoration requires a physical pointer holder",
                    ));
                }
            }
            (Op::Decorate, [id, d]) if *d == D::Aliased as u32 && self.physical_value(*id) => {}
            // Physical-only blocks are now ordinary value types. Their byte
            // layouts were consumed by the access chains and scalar transfers.
            (Op::Decorate, [id, d, ..])
                if self.schema.private_layout.contains(id) && *d == D::ArrayStride as u32 => {}
            (Op::MemberDecorate, [id, _, d, ..])
                if self.schema.private_layout.contains(id)
                    && matches!(
                        D::from_u32(*d),
                        Some(D::Offset | D::MatrixStride | D::ColMajor | D::RowMajor)
                    ) => {}
            (Op::Variable, [_, _, PHYSICAL, ..]) => return Err(invalid("physical OpVariable")),
            (op, [ty, ..])
                if (op.is_constant() || op == Op::Undef) && physical.contains_key(ty) =>
            {
                return Err(unsupported(format!("{op:?} physical pointer")))
            }
            _ => dst.extend_from_slice(w),
        }
        Ok(())
    }
}

pub(super) fn lower(
    words: &mut Vec<u32>,
    values: &BTreeMap<String, f64>,
    extensions: &mut Vec<Box<dyn Extension>>,
) -> Result<(), Error> {
    if !instructions(words).any(|(_, op, w)| {
        matches!(
            (op, &w[1..]),
            (Some(Op::Capability), [CAP])
                | (Some(Op::MemoryModel), [MODEL, _])
                | (Some(Op::TypePointer), [_, PHYSICAL, _])
        )
    }) {
        return Ok(());
    }
    // Expanding whole arrays needs the same resolved lengths as ordinary
    // import, including derived SpecConstantOp values. Freeze only the layout
    // view. Leave the real pass to record and validate the original SpecIds.
    let mut resolved;
    let layout = if instructions(words).any(|(_, op, _)| op == Some(Op::TypeArray))
        && instructions(words)
            .any(|(_, op, _)| matches!(op, Some(Op::SpecConstant | Op::SpecConstantOp)))
    {
        resolved = words.clone();
        super::super::spv::specialize::freeze(&mut resolved, values)?;
        &resolved
    } else {
        &*words
    };
    let schema = Schema::read(layout)?;
    let mut b = Builder::new(schema, words[3])?;
    let mut header = words[..5].to_vec();
    let mut annotations = Vec::new();
    let mut types = Vec::new();
    push(&mut types, Op::TypeInt, &[b.address, 64, 0]);
    let mut cap = false;
    let mut model = false;
    let mut in_types = false;
    let mut functions = false;
    let ext = [
        "SPV_KHR_physical_storage_buffer",
        "SPV_EXT_physical_storage_buffer",
    ]
    .map(string_words);
    for (at, op, w) in instructions(words) {
        let op = op.ok_or_else(|| unsupported(format!("unknown opcode at word {at}")))?;
        let name = match (op, &w[1..]) {
            (Op::Name, [_, name @ ..]) | (Op::MemberName | Op::EntryPoint, [_, _, name @ ..]) => {
                Some(name)
            }
            _ => None,
        };
        if let Some(name) = name {
            if string(name)?.contains(emit::PREFIX) {
                return Err(unsupported(
                    "source collides with reserved physical intrinsic names",
                ));
            }
        }
        functions |= op == Op::Function;
        in_types |= op.is_type() || op.is_constant() || matches!(op, Op::Variable | Op::Undef);
        if functions {
            b.instruction(op, w)?;
        } else if in_types {
            b.declaration(&mut types, op, w)?;
        } else if op.is_annotation() {
            b.declaration(&mut annotations, op, w)?;
        } else {
            match (op, &w[1..]) {
                (Op::Capability, [CAP]) => {
                    cap = true;
                    // The physical capability implies Shader. The lowered IR
                    // additionally uses 64-bit integer arithmetic on Metal.
                    push(&mut header, op, &[spirv::Capability::Shader as u32]);
                    push(&mut header, op, &[spirv::Capability::Int64 as u32]);
                }
                (Op::Extension, name) if ext.iter().any(|n| n == name) => {}
                (Op::MemoryModel, [MODEL, memory])
                    if !model && *memory == spirv::MemoryModel::GLSL450 as u32 =>
                {
                    model = true;
                    push(
                        &mut header,
                        op,
                        &[spirv::AddressingModel::Logical as u32, *memory],
                    );
                }
                (Op::MemoryModel, _) => {
                    return Err(unsupported(
                        "expected a single PhysicalStorageBuffer64 GLSL450 memory model",
                    ))
                }
                _ => b.declaration(&mut header, op, w)?,
            }
        }
    }
    if !cap || !model || !functions {
        return Err(invalid(
            "missing address capability, memory model or functions",
        ));
    }
    header[3] = b.next;
    header.extend(b.names);
    header.extend(annotations);
    header.extend(types);
    header.extend(b.declarations);
    header.extend(b.functions);
    header.extend(b.code);
    extensions.push(Box::new(b.output));
    *words = header;
    Ok(())
}

#[cfg(test)]
mod tests;
