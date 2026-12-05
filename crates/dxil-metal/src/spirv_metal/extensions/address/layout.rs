//! Resolve byte offsets from the original SPIR-V types. A physical pointer
//! stored inside a block occupies eight bytes and ends that layout traversal.
//! A subsequent dereference starts a new traversal, even for recursive blocks.

use super::*;
use std::collections::BTreeSet;

#[derive(Clone, Copy, Default)]
struct Decorations {
    offset: Option<u32>,
    stride: Option<u32>,
    matrix_stride: Option<u32>,
    row_major: Option<bool>,
    non_readable: bool,
    non_writable: bool,
}

impl Decorations {
    fn add(&mut self, kind: u32, args: &[u32]) -> Result<(), Error> {
        let bad = || invalid(format!("malformed or duplicate decoration {kind}"));
        let scalar = |field: &mut Option<u32>| {
            let [n] = *args else { return Err(bad()) };
            field.replace(n).is_none().then_some(()).ok_or_else(bad)
        };
        match D::from_u32(kind) {
            Some(D::Offset) => scalar(&mut self.offset)?,
            Some(D::ArrayStride) => scalar(&mut self.stride)?,
            Some(D::MatrixStride) => scalar(&mut self.matrix_stride)?,
            Some(d @ (D::RowMajor | D::ColMajor)) => {
                if !args.is_empty() || self.row_major.replace(d == D::RowMajor).is_some() {
                    return Err(bad());
                }
            }
            Some(D::NonReadable) => self.non_readable = true,
            Some(D::NonWritable) => self.non_writable = true,
            Some(D::Coherent | D::Volatile) => {
                return Err(unsupported(
                    "coherent or volatile memory in physical module",
                ))
            }
            _ => {}
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct View {
    pub ty: u32,
    // Carry a member's matrix layout through arrays and split access chains.
    matrix: Option<(u32, bool)>,
    component_stride: Option<u32>,
    non_readable: bool,
    non_writable: bool,
}

impl View {
    pub fn new(ty: u32) -> Self {
        Self {
            ty,
            ..Self::default()
        }
    }

    pub fn check(self, direction: Direction) -> Result<(), Error> {
        if (direction == Direction::Read && self.non_readable)
            || (direction == Direction::Write && self.non_writable)
        {
            return Err(invalid("access violates NonReadable or NonWritable"));
        }
        Ok(())
    }
}

pub(super) struct Schema<'a> {
    pub types: BTreeMap<u32, (Op, &'a [u32])>,
    pub values: BTreeMap<u32, u32>,
    pub physical: BTreeMap<u32, u32>,
    pub private_layout: BTreeSet<u32>,
    functions: BTreeMap<u32, u32>,
    constants: BTreeMap<u32, (Op, &'a [u32])>,
    decorations: BTreeMap<(u32, Option<u32>), Decorations>,
}

impl<'a> Schema<'a> {
    pub fn read(words: &'a [u32]) -> Result<Self, Error> {
        let mut s = Self {
            types: BTreeMap::new(),
            values: BTreeMap::new(),
            physical: BTreeMap::new(),
            private_layout: BTreeSet::new(),
            functions: BTreeMap::new(),
            constants: BTreeMap::new(),
            decorations: BTreeMap::new(),
        };
        let mut forwards = BTreeSet::new();
        let mut logical = Vec::new();
        let mut in_function = false;
        for (at, op, w) in instructions(words) {
            let Some(op) = op else { continue };
            let bad = || invalid(format!("bad {op:?} at word {at}"));
            match (op, &w[1..]) {
                (Op::Decorate, [id, kind, args @ ..]) => s
                    .decorations
                    .entry((*id, None))
                    .or_default()
                    .add(*kind, args)?,
                (Op::MemberDecorate, [id, member, kind, args @ ..]) => s
                    .decorations
                    .entry((*id, Some(*member)))
                    .or_default()
                    .add(*kind, args)?,
                (Op::TypeForwardPointer, [id, PHYSICAL]) if forwards.insert(*id) => {}
                (Op::TypeForwardPointer | Op::Decorate | Op::MemberDecorate, _) => {
                    return Err(bad())
                }
                (op, [id, args @ ..]) if op.is_type() => {
                    if *id == 0 || *id >= words[3] || s.types.insert(*id, (op, args)).is_some() {
                        return Err(bad());
                    }
                    if op == Op::TypePointer {
                        let [space, base] = *args else {
                            return Err(bad());
                        };
                        if space == PHYSICAL {
                            s.physical.insert(*id, base);
                        } else if space != spirv::StorageClass::Function as u32
                            && space != spirv::StorageClass::Private as u32
                        {
                            // Never repack a type that is also exposed through a
                            // descriptor, push constant, stage IO or shared memory.
                            logical.push(base);
                        }
                    }
                }
                (Op::FunctionEnd, _) => in_function = false,
                (op, [ty, id, args @ ..])
                    if op.is_constant()
                    || matches!(op, Op::Variable | Op::Undef | Op::Function)
                    // In function code the first operand of a typed result is a
                    // type ID. Other instructions here start with a value, label
                    // or file ID, in a disjoint namespace. Never infer results
                    // from literal operands in the module header or annotations.
                    || (in_function && !op.is_debug() && s.types.contains_key(ty)) =>
                {
                    in_function |= op == Op::Function;
                    if *id == 0 || *id >= words[3] || s.values.insert(*id, *ty).is_some() {
                        return Err(bad());
                    }
                    if op.is_constant() {
                        s.constants.insert(*id, (op, args));
                    }
                    if op == Op::Function {
                        let [_, sig] = *args else { return Err(bad()) };
                        s.functions.insert(*id, sig);
                    }
                }
                _ => {}
            }
        }
        for id in forwards {
            let base = s
                .physical
                .get(&id)
                .ok_or_else(|| invalid("unresolved physical forward pointer"))?;
            if s.ty(*base)?.0 != Op::TypeStruct {
                return Err(invalid("physical forward pointer must refer to a struct"));
            }
        }
        let exposed = s.contained_types(logical)?;
        let pointed = s.contained_types(s.physical.values().copied().collect())?;
        s.private_layout = pointed.difference(&exposed).copied().collect();
        Ok(s)
    }

    fn contained_types(&self, mut work: Vec<u32>) -> Result<BTreeSet<u32>, Error> {
        let mut seen = BTreeSet::new();
        while let Some(id) = work.pop() {
            if seen.insert(id) {
                match self.ty(id)? {
                    (Op::TypeStruct, members) => work.extend_from_slice(members),
                    (
                        Op::TypeArray | Op::TypeRuntimeArray | Op::TypeMatrix | Op::TypeVector,
                        [base, ..],
                    ) => work.push(*base),
                    _ => {}
                }
            }
        }
        Ok(seen)
    }

    fn decor(&self, id: u32, member: Option<u32>) -> Decorations {
        self.decorations
            .get(&(id, member))
            .copied()
            .unwrap_or_default()
    }

    pub fn ty(&self, id: u32) -> Result<(Op, &'a [u32]), Error> {
        self.types
            .get(&id)
            .copied()
            .ok_or_else(|| invalid(format!("unknown type %{id}")))
    }

    pub fn value(&self, id: u32) -> Result<u32, Error> {
        self.values
            .get(&id)
            .copied()
            .ok_or_else(|| invalid(format!("unknown value %{id}")))
    }

    pub fn pointer(&self, id: u32) -> Result<(u32, u32), Error> {
        let (Op::TypePointer, [space, base]) = self.ty(self.value(id)?)? else {
            return Err(invalid(format!("%{id} is not a typed pointer")));
        };
        Ok((*space, *base))
    }

    pub fn signature(&self, id: u32) -> Result<(u32, &'a [u32]), Error> {
        let ty = self
            .functions
            .get(&id)
            .ok_or_else(|| invalid(format!("unknown function %{id}")))?;
        let (Op::TypeFunction, [result, args @ ..]) = self.ty(*ty)? else {
            return Err(invalid("missing function signature"));
        };
        Ok((*result, args))
    }

    /// AliasedPointer and RestrictPointer describe stored physical pointers.
    /// Strip neither decoration from an unrelated type.
    pub fn holds_pointer(&self, id: u32) -> Result<bool, Error> {
        let mut ty = self.value(id)?;
        let mut dereferenced = false;
        for _ in 0..=self.types.len() {
            match self.ty(ty)? {
                (Op::TypePointer, [_, base]) if !dereferenced => {
                    dereferenced = true;
                    ty = *base;
                }
                (Op::TypeArray | Op::TypeRuntimeArray, [base, ..]) => ty = *base,
                _ => return Ok(dereferenced && self.physical.contains_key(&ty)),
            }
        }
        Err(invalid("cyclic array type"))
    }

    pub fn integer(&self, ty: u32) -> Result<(u32, bool), Error> {
        match self.ty(ty)? {
            (Op::TypeInt, [bits @ (16 | 32 | 64), signed @ (0 | 1)]) => Ok((*bits, *signed != 0)),
            _ => Err(unsupported(format!(
                "expected 16/32/64-bit integer type, got %{ty}"
            ))),
        }
    }

    pub fn literal(&self, id: u32) -> Result<u32, Error> {
        let width = self.integer(self.value(id)?)?.0;
        match (width, self.constants.get(&id).copied()) {
            (16 | 32, Some((Op::Constant, [x]))) | (64, Some((Op::Constant, [x, 0]))) => Ok(*x),
            _ => Err(unsupported(format!(
                "expected ordinary integer literal %{id}"
            ))),
        }
    }

    pub fn lane(&self, ty: u32) -> Result<Option<LaneKind>, Error> {
        Ok(match self.ty(ty)? {
            (Op::TypePointer, [PHYSICAL, _]) => Some(LaneKind::Address64),
            (Op::TypeInt, [16, _]) | (Op::TypeFloat, [16]) => Some(LaneKind::Bits16),
            (Op::TypeInt, [32, _]) | (Op::TypeFloat, [32]) => Some(LaneKind::Bits32),
            (Op::TypeInt, [64, _]) => Some(LaneKind::Bits64),
            (Op::TypeVector | Op::TypeMatrix | Op::TypeArray | Op::TypeStruct, _) => None,
            _ => return Err(unsupported(format!("physical transfer of type %{ty}"))),
        })
    }

    fn scalar_size(&self, ty: u32) -> Result<u32, Error> {
        self.lane(ty)?
            .map(LaneKind::bytes)
            .ok_or_else(|| invalid("expected scalar component"))
    }

    pub fn stride(&self, ty: u32) -> Result<u32, Error> {
        self.decor(ty, None)
            .stride
            .filter(|&s| s != 0)
            .ok_or_else(|| invalid(format!("missing or zero ArrayStride on %{ty}")))
    }

    pub fn count(&self, ty: u32) -> Result<u32, Error> {
        let count = match self.ty(ty)? {
            (Op::TypeStruct, members) => members.len() as u32,
            (Op::TypeVector | Op::TypeMatrix, [_, n @ 2..=4]) => *n,
            (Op::TypeArray, [_, length]) => self.literal(*length)?,
            _ => return Err(unsupported(format!("unsized or invalid aggregate %{ty}"))),
        };
        if !(1..=4096).contains(&count) {
            return Err(unsupported(
                "physical aggregate transfer exceeds expansion limit or is empty",
            ));
        }
        Ok(count)
    }

    pub fn member(&self, view: View, index: u32) -> Result<(u32, View), Error> {
        let (Op::TypeStruct, members) = self.ty(view.ty)? else {
            return Err(invalid("member selection outside a struct"));
        };
        let ty = *members
            .get(index as usize)
            .ok_or_else(|| invalid("struct member out of range"))?;
        let d = self.decor(view.ty, Some(index));
        let offset = d
            .offset
            .ok_or_else(|| invalid(format!("missing Offset on %{} member {index}", view.ty)))?;
        let matrix = match (d.matrix_stride, d.row_major) {
            (None, None) => None,
            (Some(n), Some(row)) if n > 0 => Some((n, row)),
            _ => return Err(invalid("incomplete matrix layout")),
        };
        Ok((
            offset,
            View {
                ty,
                matrix,
                component_stride: None,
                non_readable: view.non_readable || d.non_readable,
                non_writable: view.non_writable || d.non_writable,
            },
        ))
    }

    /// Return a byte multiplier and the indexed element's layout. SPIR-V
    /// indexes matrices by logical column even in row-major memory.
    pub fn indexed(&self, v: View) -> Result<(u32, View), Error> {
        match self.ty(v.ty)? {
            (Op::TypeArray | Op::TypeRuntimeArray, [base, ..]) => {
                Ok((self.stride(v.ty)?, View { ty: *base, ..v }))
            }
            (Op::TypeVector, [base, _]) => Ok((
                v.component_stride.unwrap_or(self.scalar_size(*base)?),
                View {
                    ty: *base,
                    component_stride: None,
                    ..v
                },
            )),
            (Op::TypeMatrix, [column, columns]) => {
                let (stride, row) = v
                    .matrix
                    .ok_or_else(|| invalid("missing MatrixStride or major order"))?;
                let (Op::TypeVector, [scalar, rows]) = self.ty(*column)? else {
                    return Err(invalid("malformed matrix column"));
                };
                let size = self.scalar_size(*scalar)?;
                if stride % size != 0 || stride / size < if row { *columns } else { *rows } {
                    return Err(invalid("misaligned or short MatrixStride"));
                }
                let (col_step, lane_step) = if row { (size, stride) } else { (stride, size) };
                Ok((
                    col_step,
                    View {
                        ty: *column,
                        matrix: None,
                        component_stride: Some(lane_step),
                        ..v
                    },
                ))
            }
            _ => Err(invalid(format!("cannot index physical type %{}", v.ty))),
        }
    }
}
