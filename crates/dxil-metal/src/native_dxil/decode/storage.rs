//! DXIL's LLVM 3.7-style storage records. Check exact type IDs while the
//! table is available. Both forms of GEP use the same layout calculation.
use super::super::memory::atomic::{Operation, Order, Shared};
use super::super::memory::{Access, Global, PRIVATE, SHARED};
use super::*;
use std::collections::BTreeMap;

fn get(types: &[Type], id: usize) -> Result<&Type> {
    types
        .get(id)
        .ok_or_else(|| invalid(format!("unknown storage type {id}")))
}

fn pointer(types: &[Type], ty: usize) -> Result<(usize, u32)> {
    match get(types, ty)? {
        Type::Pointer(t, space) => Ok((*t, *space)),
        _ => Err(invalid(format!("expected pointer type {ty}"))),
    }
}

fn pointer_to(types: &[Type], elem: usize, space: u32) -> Result<usize> {
    types
        .iter()
        .position(|t| matches!(t, Type::Pointer(e,s) if (*e,*s)==(elem,space)))
        .ok_or_else(|| {
            invalid(format!(
                "missing pointer to type {elem} in address space {space}"
            ))
        })
}

#[derive(Clone, Copy)]
struct Layout {
    bytes: u32,
    align: u32,
    minimum: bool,
}

pub(in super::super) fn storage_bytes(types: &[Type], ty: usize) -> Result<u32> {
    Ok(layout(types, ty)?.bytes)
}

// Both DXIL layouts use 32-bit pointers and naturally aligned i32/f32.
// Packing changes nothing for nonempty aggregates made solely of words.
// Memoization bounds work on DAGs, depth bounds recursion even for cycles.
fn layout(types: &[Type], ty: usize) -> Result<Layout> {
    // Keep the same byte strides for packed and unpacked records. Reject
    // shapes where vector alignment could introduce implicit padding.
    fn size(
        types: &[Type],
        t: usize,
        depth: usize,
        memo: &mut BTreeMap<usize, Layout>,
    ) -> Result<Layout> {
        if depth > 48 {
            return Err(unsupported("nested or recursive storage type"));
        }
        if let Some(&n) = memo.get(&t) {
            return Ok(n);
        }
        let overflow = || unsupported("storage type exceeds 32-bit address space");
        let n = match get(types, t)? {
            Type::Plain(s @ (UINT | FLOAT | MIN_FLOAT)) => Layout {
                bytes: 4,
                align: 4,
                minimum: *s == MIN_FLOAT,
            },
            Type::Vector(elem, count @ (2 | 4))
                if matches!(get(types, *elem)?, Type::Plain(UINT | FLOAT)) =>
            {
                let bytes = *count as u32 * 4;
                Layout {
                    bytes,
                    align: bytes,
                    minimum: false,
                }
            }
            Type::Array(elem, count) => {
                let e = size(types, *elem, depth + 1, memo)?;
                Layout {
                    bytes: e
                        .bytes
                        .checked_mul((*count).try_into().map_err(|_| overflow())?)
                        .ok_or_else(overflow)?,
                    ..e
                }
            }
            Type::Struct(_, fields) => {
                let mut total = 0u32;
                let mut align = 4;
                let mut minimum = false;
                for &field in fields {
                    let f = size(types, field, depth + 1, memo)?;
                    // A GEP from a field can reach another word of the same
                    // allocation. Keep the representation uniform throughout.
                    if total != 0 && f.minimum != minimum {
                        return Err(unsupported("mixed minimum-precision storage"));
                    }
                    minimum = f.minimum;
                    if total % f.align != 0 {
                        return Err(unsupported("padded vector field"));
                    }
                    align = align.max(f.align);
                    total = total.checked_add(f.bytes).ok_or_else(overflow)?;
                }
                if total % align != 0 {
                    return Err(unsupported("padded vector record"));
                }
                Layout {
                    bytes: total,
                    align,
                    minimum,
                }
            }
            other => {
                return Err(unsupported(format!(
                    "storage type {t} ({other:?}), expected 32-bit words"
                )))
            }
        };
        if n.bytes == 0 {
            return Err(unsupported("empty storage type"));
        }
        memo.insert(t, n);
        Ok(n)
    }
    size(types, ty, 0, &mut BTreeMap::new())
}

pub(super) fn legacy_layout(module: &stream::Block) -> Result<bool> {
    let mut layouts = module.records.iter().filter(|r| r.code == 3);
    let layout = stream::string(
        &layouts
            .next()
            .ok_or_else(|| invalid("missing storage data layout"))?
            .data,
    )?;
    if layouts.next().is_some() {
        return Err(invalid("duplicate storage data layout"));
    }
    match layout.as_str() {
        "e-m:e-p:32:32-i1:32-i8:32-i16:32-i32:32-i64:64-f16:32-f32:32-f64:64-n8:16:32:64" => {
            Ok(true)
        }
        "e-m:e-p:32:32-i1:32-i8:8-i16:16-i32:32-i64:64-f16:16-f32:32-f64:64-n8:16:32:64" => {
            Ok(false)
        }
        _ => Err(unsupported(format!("storage data layout {layout:?}"))),
    }
}

fn alignment(encoded: u64) -> Result<()> {
    if encoded > 32 {
        return Err(invalid("bad LLVM alignment"));
    }
    // The IR never exposes a machine address. Every permitted access is
    // exactly one word. A stronger source promise is unnecessary in Metal.
    Ok(())
}

pub(super) fn check_cast(types: &[Type], minimum: bool, src: usize, dest: usize) -> Result<()> {
    if !minimum {
        return Ok(());
    }
    let (src, _) = pointer(types, src)?;
    let (dest, _) = pointer(types, dest)?;
    // DXC casts allocas to i8* for llvm.lifetime. Byte pointers cannot
    // be loaded, stored through, or cast back past the layout check.
    if get(types, dest)? != &Type::Plain(BYTE)
        && layout(types, src)?.minimum != layout(types, dest)?.minimum
    {
        return Err(unsupported(
            "pointer reinterpretation of minimum-precision storage",
        ));
    }
    Ok(())
}

impl Import {
    pub(super) fn global(&mut self, fields: &[u64]) -> Result<()> {
        let &[t, flags, init, link, align, section, ref rest @ ..] = fields else {
            return Err(invalid("short GLOBALVAR"));
        };
        if !matches!(link, 0 | 3 | 9)
            || section != 0
            || rest
                .iter()
                .enumerate()
                .any(|(i, &x)| x != 0 && !(i == 2 && x == 1))
        {
            return Err(unsupported("global linkage, section or attributes"));
        }
        alignment(align)?;
        let ty = if flags & 2 != 0 {
            let space = u32::try_from(flags >> 2).map_err(|_| invalid("global address space"))?;
            pointer_to(&self.types, t as usize, space)?
        } else {
            if flags > 1 {
                return Err(invalid("implicit global address space flags"));
            }
            t as usize
        };
        let (elem, space) = pointer(&self.types, ty)?;
        if self.library && space == PRIVATE && flags & 1 == 1 && init == 0 && link == 0 {
            let id = self.push(ty, Data::External(String::new()))?;
            // Keep exact LLVM pointee checks in the decoder. This symbol is
            // bound through metadata, never an executable storage address.
            self.ir.values[id].ty = Ty::Other;
            return Ok(());
        }
        match (space, flags & 1) {
            (SHARED, 0) => (),
            (PRIVATE, 1) if init != 0 && matches!(link, 3 | 9) => (),
            _ => {
                return Err(unsupported(format!(
                    "global in address space {space}, constant={}, linkage={link}",
                    flags & 1
                )))
            }
        }
        let words = storage_bytes(&self.types, elem)? / 4;
        let base = self.ir.values.len();
        self.push(ty, Data::Address { base, bytes: 0 })?;
        self.ir.globals.insert(
            base,
            Global {
                name: String::new(),
                words,
                initial: None,
            },
        );
        Ok(())
    }

    // Initializers are one-based references to the module constants that
    // follow the declarations. Do not resolve against function-local IDs.
    pub(super) fn initializers(&mut self, module: &stream::Block) -> Result<()> {
        if !self.library
            && self.ir.globals.is_empty()
            && !module
                .children(FUNCTION_BLOCK)
                .any(|b| b.records.iter().any(|r| r.code == 19))
        {
            return Ok(());
        }
        legacy_layout(module)?;
        let mut remaining = 1 << 20; // Bound materialized zero/aggregate expansion.
        for (base, r) in module
            .records
            .iter()
            .filter(|r| matches!(r.code, 7 | 8))
            .enumerate()
        {
            if !self.ir.globals.contains_key(&base) {
                continue;
            }
            let Some(id) = r.data[2].checked_sub(1).map(|x| x as usize) else {
                continue;
            };
            let (elem, space) = pointer(&self.types, self.value_types[base])?;
            if self.value_types.get(id) != Some(&elem) {
                return Err(invalid(format!("initializer type of global %{base}")));
            }
            if space == SHARED {
                if !self.ir.undef(id) {
                    return Err(unsupported(format!(
                        "initialized threadgroup global %{base}"
                    )));
                }
            } else {
                let words = self.ir.globals[&base].words;
                remaining = u32::checked_sub(remaining, words)
                    .ok_or_else(|| unsupported("constant storage expansion limit"))?;
                let mut data = Vec::new();
                self.initializer(elem, id, &mut data)
                    .map_err(|e| e.at(format!("initializer of global %{base}")))?;
                self.ir.globals.get_mut(&base).unwrap().initial = Some(data);
            }
        }
        Ok(())
    }

    fn initializer(&self, ty: usize, id: Id, out: &mut Vec<u32>) -> Result<()> {
        if self.value_types.get(id) != Some(&ty) {
            return Err(invalid("initializer field type"));
        }
        match (get(&self.types, ty)?, &self.ir.value(id)?.data) {
            (_, Data::Zero) => out.resize(
                out.len() + (storage_bytes(&self.types, ty)? / 4) as usize,
                0,
            ),
            (Type::Plain(UINT | FLOAT | MIN_FLOAT), Data::Bits(_)) => out.push(self.ir.uint(id)?),
            (Type::Array(elem, n) | Type::Vector(elem, n), Data::Packed(words))
                if *n == words.len() as u64
                    && matches!(self.shape(*elem)?, UINT | FLOAT | MIN_FLOAT) =>
            {
                for &x in words {
                    out.push(if self.shape(*elem)? == MIN_FLOAT {
                        super::super::precision::widen(x)?
                    } else {
                        x.try_into().map_err(|_| invalid("oversized DATA word"))?
                    });
                }
            }
            (Type::Array(elem, n) | Type::Vector(elem, n), Data::Aggregate(fields))
                if *n == fields.len() as u64 =>
            {
                for &v in fields {
                    self.initializer(*elem, v, out)?;
                }
            }
            (Type::Struct(_, types), Data::Aggregate(fields)) if types.len() == fields.len() => {
                for (&t, &v) in types.iter().zip(fields) {
                    self.initializer(t, v, out)?;
                }
            }
            (_, Data::Undef) => return Err(unsupported("undefined constant initializer")),
            _ => return Err(invalid("initializer shape or constant kind")),
        }
        Ok(())
    }

    pub(super) fn constant_address(&self, dest: usize, r: &stream::Record) -> Result<Data> {
        let (ptr, bytes) = if r.code == 11 {
            let [11, src, id] = r.data[..] else {
                return Err(unsupported(
                    "constant expression other than pointer bitcast",
                ));
            };
            if self.value_types.get(id as usize) != Some(&(src as usize))
                || pointer(&self.types, src as usize)?.1 != pointer(&self.types, dest)?.1
            {
                return Err(invalid("constant pointer bitcast type or address space"));
            }
            check_cast(&self.types, self.minimum, src as usize, dest)?;
            if self.library && matches!(self.ir.value(id as usize)?.data, Data::External(_)) {
                return Ok(Data::ExternalCast(id as usize));
            }
            (id as usize, 0)
        } else {
            let mut words = &r.data[..];
            let explicit = if words.len() % 2 != 0 {
                let t = words[0] as usize;
                words = &words[1..];
                Some(t)
            } else {
                None
            };
            let mut pairs = Vec::new();
            for pair in words.chunks_exact(2) {
                let (t, id) = (pair[0] as usize, pair[1] as usize);
                if self.value_types.get(id) != Some(&t) {
                    return Err(invalid("constant GEP operand type or reference"));
                }
                pairs.push((id, t));
            }
            if let Some((ty, symbol, index)) =
                descriptor_element(&self.types, &self.ir, explicit, &pairs)?
            {
                if ty != dest {
                    return Err(invalid("constant descriptor GEP result type"));
                }
                return Ok(Data::ExternalElement {
                    symbol,
                    index: self.ir.uint(index)?,
                });
            }
            let chain = chain(&self.types, &self.ir, explicit, &pairs)?;
            if chain.ty != dest || !chain.strides.is_empty() {
                return Err(invalid("constant GEP result type or nonconstant index"));
            }
            (chain.args[0], chain.bytes)
        };
        let Data::Address { base, bytes: prior } = self.ir.value(ptr)?.data else {
            return Err(unsupported("constant pointer without a global allocation"));
        };
        Ok(Data::Address {
            base,
            bytes: prior.wrapping_add(bytes),
        })
    }
}

struct Chain {
    ty: usize,
    args: Vec<Id>,
    bytes: u32,
    strides: Vec<u32>,
}

// Opaque resource arrays have no shader-visible byte layout. Preserve the
// declaration and the element number until library binding resolution.
fn descriptor_element(
    types: &[Type],
    ir: &Shader,
    explicit: Option<usize>,
    pairs: &[(Id, usize)],
) -> Result<Option<(usize, Id, Id)>> {
    let Some(&(symbol, ty)) = pairs.first() else {
        return Ok(None);
    };
    if !ir
        .values
        .get(symbol)
        .is_some_and(|v| matches!(v.data, Data::External(_)))
    {
        return Ok(None);
    }
    let (array, space) = pointer(types, ty)?;
    if space != PRIVATE || explicit.is_some_and(|t| t != array) {
        return Err(invalid("library descriptor GEP source"));
    }
    let Type::Array(elem, _) = get(types, array)? else {
        return Err(unsupported("GEP into a non-array library descriptor"));
    };
    let &[_, (zero, z), (index, i)] = pairs else {
        return Err(unsupported("multidimensional library descriptor GEP"));
    };
    if !matches!(get(types, z)?, Type::Plain(UINT | Ty::Scalar(Scalar::U64)))
        || ir.bits(zero)? != 0
        || !matches!(get(types, i)?, Type::Plain(UINT))
    {
        return Err(unsupported(
            "expected library descriptor GEP [0, i32 index]",
        ));
    }
    Ok(Some((pointer_to(types, *elem, space)?, symbol, index)))
}

// The first index steps between whole pointees. Only subsequent indices
// descend into arrays or structures. GEP indices are signed and truncated
// or extended to the pointer width. Unsigned byte arithmetic implements
// that wrap without forming an out-of-range intermediate C++ pointer.
fn chain(
    types: &[Type],
    ir: &Shader,
    explicit: Option<usize>,
    pairs: &[(Id, usize)],
) -> Result<Chain> {
    let (&(ptr, t), indices) = pairs
        .split_first()
        .ok_or_else(|| invalid("GEP missing base"))?;
    if ir
        .values
        .get(ptr)
        .is_some_and(|v| matches!(v.data, Data::External(_) | Data::ExternalCast(_)))
    {
        return Err(unsupported(
            "indexed library resource requires descriptor array lowering",
        ));
    }
    let (mut elem, space) = pointer(types, t)?;
    if explicit.is_some_and(|e| e != elem) {
        return Err(invalid("GEP source element type"));
    }
    let mut c = Chain {
        ty: t,
        args: vec![ptr],
        bytes: 0,
        strides: vec![],
    };
    for (n, &(index, t)) in indices.iter().enumerate() {
        let constant = match get(types, t)? {
            Type::Plain(UINT) => match ir.values.get(index).map(|v| &v.data) {
                Some(Data::Zero | Data::Bits(_)) => Some(ir.uint(index)?),
                _ => None,
            },
            Type::Plain(Ty::Scalar(Scalar::U64)) => Some(
                ir.bits(index)
                    .map_err(|_| unsupported("dynamic i64 GEP index"))? as u32,
            ),
            _ => return Err(unsupported("GEP index width")),
        };
        if n != 0 {
            match get(types, elem)? {
                Type::Array(t, _) | Type::Vector(t, _) => elem = *t,
                Type::Struct(_, fields) => {
                    if !matches!(get(types, t)?, Type::Plain(UINT)) {
                        return Err(invalid("structure index must be i32"));
                    }
                    let field =
                        constant.ok_or_else(|| invalid("dynamic structure index"))? as usize;
                    elem = *fields
                        .get(field)
                        .ok_or_else(|| invalid("structure index out of range"))?;
                    for &f in &fields[..field] {
                        c.bytes = c.bytes.wrapping_add(storage_bytes(types, f)?);
                    }
                    continue;
                }
                _ => return Err(invalid("GEP descends into non-aggregate")),
            }
        }
        let stride = storage_bytes(types, elem)?;
        if let Some(i) = constant {
            c.bytes = c.bytes.wrapping_add(i.wrapping_mul(stride));
        } else {
            c.args.push(index);
            c.strides.push(stride);
        }
    }
    c.ty = pointer_to(types, elem, space)?;
    Ok(c)
}

pub(super) fn lifetime(
    ret: usize,
    params: &[usize],
    p: &mut Operands<'_>,
    args: &mut Vec<Id>,
) -> Result<(usize, Op)> {
    let &[size, ptr] = params else {
        return Err(invalid("lifetime signature"));
    };
    args.extend([p.typed(size)?, p.typed(ptr)?]);
    Ok((ret, Op::Memory(Access::Lifetime)))
}

pub(super) fn instruction(
    types: &[Type],
    ir: &Shader,
    code: u64,
    p: &mut Operands<'_>,
    args: &mut Vec<Id>,
) -> Result<(usize, Op)> {
    let void = || {
        types
            .iter()
            .position(|t| matches!(t, Type::Plain(Ty::Void)))
            .ok_or_else(|| invalid("missing void type"))
    };
    let (ty, access) = match code {
        4 | 30 | 43 => {
            let explicit = if code == 43 {
                if p.word()? > 1 {
                    return Err(invalid("GEP inbounds flag"));
                }
                Some(p.word()? as usize)
            } else {
                None
            };
            let mut pairs = Vec::new();
            while !p.words.is_empty() {
                pairs.push(p.pair()?);
            }
            if let Some((ty, symbol, index)) = descriptor_element(types, ir, explicit, &pairs)? {
                args.extend([symbol, index]);
                return Ok((ty, Op::Memory(Access::DescriptorIndex)));
            }
            let c = chain(types, ir, explicit, &pairs)?;
            *args = c.args;
            (
                c.ty,
                Access::Offset {
                    bytes: c.bytes,
                    strides: c.strides,
                },
            )
        }
        19 => {
            let t = p.word()? as usize;
            let count_ty = p.word()? as usize;
            let count = p.word()? as usize; // Absolute, even in relative-ID modules.
            let flags = p.word()?;
            if flags & !0x5f != 0 {
                return Err(unsupported("inalloca or unknown alloca flags"));
            }
            alignment(flags & 31)?;
            if p.types.get(count) != Some(&count_ty)
                || !matches!(get(types, count_ty)?, Type::Plain(UINT))
            {
                return Err(invalid("alloca count reference or type"));
            }
            let count = ir
                .uint(count)
                .map_err(|_| unsupported("dynamic alloca count"))?;
            let ty = if flags & 64 != 0 {
                pointer_to(types, t, PRIVATE)?
            } else {
                t
            };
            let (elem, space) = pointer(types, ty)?;
            if space != PRIVATE {
                return Err(invalid("alloca address space"));
            }
            let bytes = storage_bytes(types, elem)?
                .checked_mul(count)
                .ok_or_else(|| unsupported("alloca size overflow"))?;
            (ty, Access::Alloca { words: bytes / 4 })
        }
        20 | 24 | 44 => {
            let (id, ptr) = p.pair()?;
            let (elem, _) = pointer(types, ptr)?;
            args.push(id);
            if code == 20 {
                if p.words.len() == 3 && p.word()? as usize != elem {
                    return Err(invalid("load type differs from pointee"));
                }
            } else if code == 44 {
                let (value, ty) = p.pair()?;
                if ty != elem {
                    return Err(invalid("store type differs from pointee"));
                }
                args.push(value);
            } else {
                args.push(p.typed(elem)?);
            }
            alignment(p.word()?)?;
            if p.word()? != 0 {
                return Err(unsupported("volatile pointer load/store"));
            }
            if code == 20 {
                (elem, Access::Load)
            } else {
                (void()?, Access::Store)
            }
        }
        // DXIL's LLVM dialect uses a typed pointer for both records. The
        // comparison carries its own type on a forward reference. The new
        // value always inherits the pointee type.
        38 | 46 => {
            let (id, ptr) = p.pair()?;
            let (elem, space) = pointer(types, ptr)?;
            if space != SHARED || !matches!(get(types, elem)?, Type::Plain(UINT)) {
                return Err(unsupported("LLVM atomics require i32 addrspace(3)*"));
            }
            args.push(id);
            if code == 46 {
                let (compare, ty) = p.pair()?;
                if ty != elem {
                    return Err(invalid("cmpxchg comparison differs from pointee"));
                }
                args.push(compare);
            }
            args.push(p.typed(elem)?);
            let op = if code == 38 {
                Operation::llvm(p.u32()?)?
            } else {
                Operation::CompareExchange
            };
            if p.word()? != 0 {
                return Err(unsupported("volatile LLVM atomic"));
            }
            let order = Order::llvm(p.u32()?)?;
            if p.word()? != 1 {
                return Err(unsupported("LLVM atomic requires cross-thread scope"));
            }
            let (ty, failure) = if code == 46 {
                let failure = Order::llvm(p.u32()?)?;
                if p.word()? != 0 {
                    return Err(unsupported("weak LLVM cmpxchg"));
                }
                let ty = types.iter().position(|t| {
                    matches!(t,Type::Struct(name, fields) if name.is_empty()
                        && matches!(&fields[..], [a,b] if *a == elem && matches!(types.get(*b),Some(Type::Plain(BOOL)))))
                }).ok_or_else(|| invalid("missing {i32,i1} cmpxchg result type"))?;
                (ty, Some(failure))
            } else {
                (elem, None)
            };
            (ty, Access::Atomic(Shared { op, order, failure }))
        }
        _ => return Err(unsupported(format!("storage instruction record {code}"))),
    };
    Ok((ty, Op::Memory(access)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimum_storage_rejects_reinterpretation_but_allows_lifetime_markers() {
        let types = vec![
            Type::Plain(MIN_FLOAT),
            Type::Array(0, 2),
            Type::Pointer(1, PRIVATE),
            Type::Plain(BYTE),
            Type::Pointer(3, PRIVATE),
            Type::Plain(UINT),
            Type::Pointer(5, PRIVATE),
            Type::Plain(FLOAT),
            Type::Pointer(7, PRIVATE),
            Type::Struct(String::new(), vec![1, 7]),
            Type::Pointer(0, PRIVATE),
        ];
        assert!(storage_bytes(&types, 9).unwrap_err().is_unsupported());
        let mut r = Import::with_types(types, false).unwrap();
        check_cast(&r.types, r.minimum, 2, 4).unwrap();
        check_cast(&r.types, r.minimum, 6, 8).unwrap();
        check_cast(&r.types, r.minimum, 2, 10).unwrap();
        for (src, dest) in [(2, 6), (6, 2), (4, 6)] {
            assert!(check_cast(&r.types, r.minimum, src, dest)
                .unwrap_err()
                .is_unsupported());
        }
        let id = r.push(1, Data::Packed(vec![0x8000, 1])).unwrap();
        let mut words = vec![];
        r.initializer(1, id, &mut words).unwrap();
        assert_eq!(words, [0x8000_0000, 2f32.powi(-24).to_bits()]);
    }

    #[test]
    fn array_of_vector_constants_preserves_lane_bits_and_checks_shape() {
        let mut r = Import::with_types(
            vec![
                Type::Plain(FLOAT),
                Type::Vector(0, 2),
                Type::Array(1, 3),
                Type::Vector(0, 3),
            ],
            true,
        )
        .unwrap();
        let neg_zero = r.push(0, Data::Bits(0x8000_0000)).unwrap();
        let nan = r.push(0, Data::Bits(0x7fc0_0123)).unwrap();
        let a = r.push(1, Data::Aggregate(vec![neg_zero, nan])).unwrap();
        let b = r.push(1, Data::Packed(vec![0x3f80_0000, 1])).unwrap();
        let z = r.push(1, Data::Zero).unwrap();
        let all = r.push(2, Data::Aggregate(vec![a, z, b])).unwrap();
        let mut words = vec![];
        r.initializer(2, all, &mut words).unwrap();
        assert_eq!(words, [0x8000_0000, 0x7fc0_0123, 0, 0, 0x3f80_0000, 1]);
        assert_eq!(storage_bytes(&r.types, 2).unwrap(), 24);
        // A padded float3 cannot use this tightly packed storage path.
        assert!(storage_bytes(&r.types, 3).unwrap_err().is_unsupported());
        for bad in [
            Data::Packed(vec![1]),
            Data::Packed(vec![0, 1 << 32]),
            Data::Aggregate(vec![a, b]),
        ] {
            let id = r.push(1, bad).unwrap();
            assert!(!r
                .initializer(1, id, &mut vec![])
                .unwrap_err()
                .is_unsupported());
        }
        let undef = r.push(1, Data::Undef).unwrap();
        assert!(r
            .initializer(1, undef, &mut vec![])
            .unwrap_err()
            .is_unsupported());
    }

    #[test]
    fn checks_llvm_atomic_record_fields_before_erasing_types() {
        let decode = |code, words: &[u64], space, scalar| -> Result<_> {
            let types = [
                Type::Plain(scalar),
                Type::Plain(BOOL),
                Type::Pointer(0, space),
                Type::Struct(String::new(), vec![0, 1]),
            ];
            let mut p = Operands {
                words,
                types: &[2, 0, 0],
                expected: &mut vec![],
                loc: Location {
                    block: 0,
                    instruction: 0,
                },
            };
            let mut args = vec![];
            let (ty, op) = instruction(&types, &Shader::default(), code, &mut p, &mut args)?;
            assert!(p.words.is_empty());
            Ok((ty, op, args))
        };
        let cmp = [3, 2, 1, 0, 6, 1, 6, 0];
        let (ty, _, args) = decode(46, &cmp, SHARED, UINT).unwrap();
        assert_eq!((ty, args), (3, vec![0, 1, 2]));
        for (field, bad, why) in [
            (3, 1, "volatile"),
            (4, 1, "ordering"),
            (5, 0, "scope"),
            (6, 7, "ordering"),
            (7, 1, "weak"),
        ] {
            let mut words = cmp;
            words[field] = bad;
            let err = decode(46, &words, SHARED, UINT).unwrap_err();
            assert!(err.to_string().contains(why), "{err}");
        }
        assert!(decode(46, &cmp[..7], SHARED, UINT).is_err());
        assert!(decode(46, &cmp, PRIVATE, UINT)
            .unwrap_err()
            .is_unsupported());
        assert!(decode(46, &cmp, SHARED, Ty::Scalar(Scalar::U64))
            .unwrap_err()
            .is_unsupported());
        for op in [2, 4, 11] {
            assert!(decode(38, &[3, 1, op, 0, 2, 1], SHARED, UINT)
                .unwrap_err()
                .is_unsupported());
        }
        let (_, op, args) = decode(38, &[3, 1, 8, 0, 2, 1], SHARED, UINT).unwrap();
        assert!(matches!(
            op,
            Op::Memory(Access::Atomic(Shared {
                op: Operation::Min,
                order: Order::Monotonic,
                failure: None
            }))
        ));
        assert_eq!(args, [0, 2]);
    }

    #[test]
    fn nested_chain_preserves_signed_indices_and_checks_the_selected_field() {
        // { float, [3 x i32] }[2].field1[lane], stepping back one whole
        // array first. A later GEP can bring an intermediate offset in range.
        let types = [
            Type::Plain(UINT),
            Type::Plain(FLOAT),
            Type::Array(0, 3),
            Type::Struct("S".into(), vec![1, 2]),
            Type::Array(3, 2),
            Type::Pointer(4, SHARED),
            Type::Pointer(0, SHARED),
        ];
        let mut ir = Shader::default();
        for data in [Data::Bits(u32::MAX as u64), Data::Bits(1), Data::Result] {
            ir.values.push(Value { ty: UINT, data });
        }
        let mut pairs = [(42, 5), (0, 0), (2, 0), (1, 0), (2, 0)];
        let c = chain(&types, &ir, Some(4), &pairs).unwrap();
        assert_eq!(c.ty, 6);
        assert_eq!(c.bytes, 4u32.wrapping_sub(32));
        assert_eq!(c.args, [42, 2, 2]);
        assert_eq!(c.strides, [16, 4]);
        assert!(chain(&types, &ir, Some(3), &pairs).is_err());
        pairs[3] = (2, 0);
        assert!(chain(&types, &ir, Some(4), &pairs).is_err());
        pairs[3] = (0, 0);
        assert!(chain(&types, &ir, Some(4), &pairs).is_err());
    }

    #[test]
    fn rejects_cyclic_empty_and_overflowing_storage() {
        let types = [
            Type::Plain(UINT),
            Type::Array(0, 0),
            Type::Array(0, 1 << 30),
            Type::Array(3, 1),
        ];
        for t in 1..=3 {
            assert!(storage_bytes(&types, t).is_err());
        }
    }
}
