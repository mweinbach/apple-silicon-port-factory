//! Scalar-aligned records at the end of storage blocks. A vector field need
//! only have component alignment under Vulkan scalarBlockLayout. Represent it
//! by a struct of scalars in memory and reconstruct the logical vector at its
//! original load. Neither host repacking nor widened loads are necessary.

use super::*;

#[derive(Clone, Copy)]
struct Field {
    scalar: u32,
    lanes: u32,
    repr: u32,
    pointer: u32,
}

pub(super) fn lower(
    words: &mut Vec<u32>,
    d: &Declarations,
    block_ptrs: &BTreeSet<u32>,
) -> Result<(), Error> {
    if block_ptrs.is_empty() {
        return Ok(());
    }
    let mut members = BTreeMap::new();
    let mut offsets = BTreeMap::new();
    let mut strides = BTreeMap::new();
    let mut vectors = BTreeMap::new();
    let mut scalars = BTreeSet::new();
    let mut literal = BTreeMap::new();
    for (_, op, w) in instructions(words) {
        match (op, w) {
            (Some(Op::TypeStruct), [_, id, fields @ ..]) => {
                members.insert(*id, fields);
            }
            (Some(Op::TypeFloat), [_, id, 32]) | (Some(Op::TypeInt), [_, id, 32, _]) => {
                scalars.insert(*id);
            }
            (Some(Op::TypeVector), [_, id, ty, n @ 2..=4]) => {
                vectors.insert(*id, (*ty, *n));
            }
            (Some(Op::MemberDecorate), [_, id, i, dec, n]) if *dec == D::Offset as u32 => {
                offsets.insert((*id, *i), *n);
            }
            (Some(Op::Decorate), [_, id, dec, n]) if *dec == D::ArrayStride as u32 => {
                strides.insert(*id, *n);
            }
            (Some(Op::Constant), [_, _, id, n]) => {
                literal.insert(*id, *n);
            }
            _ => {}
        }
    }
    let mut out = Writer::new(words);
    let mut roots = BTreeMap::new();
    let mut records = BTreeSet::new();
    let mut fields = BTreeMap::new();
    let mut tails = BTreeSet::new();
    for &(ptr, var, _) in &d.variables {
        if !block_ptrs.contains(&ptr) {
            continue;
        }
        let block = d.arrays[&d.pointers[&ptr].1].0;
        let Some(block_fields) = members.get(&block) else {
            continue;
        };
        let Some(tail) = block_fields.last() else {
            continue;
        };
        let Some(&(record, None)) = d.arrays.get(tail) else {
            continue;
        };
        let (Some(types), Some(&stride)) = (members.get(&record), strides.get(tail)) else {
            continue;
        };
        let mut packed = false;
        let mut end = 0;
        let mut align = 4;
        let mut supported = true;
        for (i, ty) in types.iter().enumerate() {
            let Some(&offset) = offsets.get(&(record, i as u32)) else {
                supported = false;
                break;
            };
            let (scalar, lanes) = vectors.get(ty).copied().unwrap_or((*ty, 1));
            if !scalars.contains(&scalar) {
                supported = false;
                break;
            }
            if offset < end || offset % 4 != 0 {
                return Err(invalid("overlapping or misaligned scalar storage record"));
            }
            let natural = 4 * lanes.next_power_of_two();
            align = align.max(natural);
            packed |= offset % natural != 0;
            end = offset
                .checked_add(lanes * 4)
                .ok_or_else(|| invalid("storage field offset overflow"))?;
        }
        if !supported || (!packed && stride % align == 0) {
            continue;
        }
        if stride < end || stride % 4 != 0 {
            return Err(invalid("invalid scalar storage record stride"));
        }
        for ty in *types {
            if let Some(&(scalar, lanes)) = vectors.get(ty) {
                if !fields.contains_key(ty) {
                    fields.insert(
                        *ty,
                        Field {
                            scalar,
                            lanes,
                            repr: out.id()?,
                            pointer: out.id()?,
                        },
                    );
                }
            }
        }
        roots.insert(var, (block_fields.len() as u32 - 1, record));
        tails.insert(*tail);
        records.insert(record);
    }
    if records.is_empty() {
        return Ok(());
    }

    // Refuse shared logical uses of a replaced storage type. No value in a
    // function, local or unrelated block may silently acquire a new layout.
    if d.arrays
        .iter()
        .any(|(id, (elem, _))| records.contains(elem) && !tails.contains(id))
        || members
            .values()
            .any(|m| m.iter().any(|t| records.contains(t)))
        || d.pointers
            .values()
            .any(|(_, t)| records.contains(t) || tails.contains(t))
    {
        return Err(unsupported("shared or address-taken scalar storage record"));
    }
    let mut annotated = false;
    let mut emitted = BTreeSet::new();
    let mut accesses = BTreeMap::new();
    for (_, op, w) in instructions(words) {
        if !annotated
            && matches!(
                op,
                Some(
                    Op::TypeVoid
                        | Op::TypeInt
                        | Op::TypeFloat
                        | Op::TypeBool
                        | Op::TypeStruct
                        | Op::TypeSampler
                        | Op::TypeFunction
                        | Op::TypeAccelerationStructureKHR
                        | Op::TypeRayQueryKHR
                )
            )
        {
            for f in fields.values() {
                for i in 0..f.lanes {
                    out.push(Op::MemberDecorate, &[f.repr, i, D::Offset as u32, 4 * i])?;
                }
            }
            annotated = true;
        }
        match (op, w) {
            (Some(Op::TypeStruct), [_, id, types @ ..]) if records.contains(id) => {
                let mut repr = vec![*id];
                for ty in types {
                    if let Some(f) = fields.get(ty) {
                        if emitted.insert(*ty) {
                            let mut args = vec![f.repr];
                            args.extend(std::iter::repeat_n(f.scalar, f.lanes as usize));
                            out.push(Op::TypeStruct, &args)?;
                            out.push(
                                Op::TypePointer,
                                &[f.pointer, S::StorageBuffer as u32, f.repr],
                            )?;
                        }
                        repr.push(f.repr);
                    } else {
                        repr.push(*ty)
                    }
                }
                out.push(Op::TypeStruct, &repr)?;
            }
            (Some(Op::AccessChain | Op::InBoundsAccessChain), [_, ptr, id, root, indices @ ..])
                if roots.contains_key(root) =>
            {
                let (tail, record) = roots[root];
                // A pointer to the block is also the operand of OpArrayLength.
                if indices.len() == 1
                    || indices
                        .get(1)
                        .and_then(|i| literal.get(i))
                        .is_some_and(|&m| m != tail)
                {
                    out.copy(w);
                    continue;
                }
                let [_, member, _, field] = indices else {
                    return Err(unsupported(
                        "expected a complete scalar storage field access",
                    ));
                };
                if literal.get(member) != Some(&tail) {
                    return Err(invalid("nonliteral block member"));
                }
                let ty = literal
                    .get(field)
                    .and_then(|&i| members[&record].get(i as usize))
                    .ok_or_else(|| invalid("invalid scalar record member"))?;
                if let Some(f) = fields.get(ty) {
                    if d.pointers.get(ptr).map(|p| p.1) != Some(*ty) {
                        return Err(invalid("packed field pointer type"));
                    }
                    let mut args = w[1..].to_vec();
                    args[0] = f.pointer;
                    out.push(op.unwrap(), &args)?;
                    accesses.insert(*id, (*ty, *f));
                } else {
                    out.copy(w)
                }
            }
            (Some(Op::Load), [_, ty, id, ptr, flags @ ..]) if accesses.contains_key(ptr) => {
                let (logical, f) = accesses[ptr];
                if logical != *ty || !(flags.is_empty() || flags == [0]) {
                    return Err(unsupported("packed field load type or memory operands"));
                }
                let value = out.value(Op::Load, f.repr, &[*ptr])?;
                let mut args = vec![*ty, *id];
                for lane in 0..f.lanes {
                    args.push(out.value(Op::CompositeExtract, f.scalar, &[value, lane])?);
                }
                out.push(Op::CompositeConstruct, &args)?;
            }
            (Some(Op::Store | Op::CopyMemory | Op::CopyMemorySized), [_, ptr, ..])
                if accesses.contains_key(ptr) =>
            {
                return Err(unsupported("packed vector store"));
            }
            _ => out.copy(w),
        }
    }
    *words = out.finish();
    Ok(())
}
