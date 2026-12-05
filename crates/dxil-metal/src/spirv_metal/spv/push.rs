//! Vulkan pushes whole 32-bit words, including blocks whose logical fields
//! are 16-bit. Naga 30 rejects such fields in the immediate address space.
//! Keep the same bytes, offsets and push binding. Read only words needed by
//! the original load. Decode low/high lanes with integer operations before
//! reinterpreting their bits (in particular, never convert half numerically).

use std::collections::{BTreeMap, BTreeSet};

use spirv::{Capability, StorageClass};

use super::{edit::Writer, instructions, invalid, unsupported, Error, Op, D};

const PUSH: u32 = StorageClass::PushConstant as u32;

#[derive(Clone, Copy)]
struct Field {
    ty: u32,
    scalar: u32,
    width: u32,
    lanes: u32,
    offset: u32,
}

pub(in crate::spirv_metal) fn lower(
    words: &mut Vec<u32>,
    notes: &mut Vec<String>,
) -> Result<(), Error> {
    let narrow = Capability::StoragePushConstant16 as u32;
    if !instructions(words).any(|(_, op, w)| op == Some(Op::Capability) && w[1..] == [narrow]) {
        return Ok(());
    }
    let mut out = Writer::new(words);
    let mut ints = BTreeMap::new();
    let mut widths = BTreeMap::new();
    let mut vectors = BTreeMap::new();
    let mut ptrs = BTreeMap::new();
    let mut structs = BTreeMap::new();
    let mut offsets = BTreeMap::new();
    let mut indices = BTreeMap::new();
    let mut caps = BTreeSet::new();
    let mut variables = Vec::new();
    for (_, op, w) in instructions(words) {
        match (op, w) {
            (Some(Op::Capability), [_, c]) => {
                caps.insert(*c);
            }
            (Some(Op::TypeInt), [_, id, b, s]) => {
                if *s == 0 {
                    ints.insert(*b, *id);
                }
                widths.insert(*id, *b);
            }
            (Some(Op::TypeFloat), [_, id, b]) => {
                widths.insert(*id, *b);
            }
            (Some(Op::TypeVector), [_, id, t, n]) => {
                vectors.insert(*id, (*t, *n));
            }
            (Some(Op::TypePointer), [_, id, PUSH, t]) => {
                ptrs.insert(*id, *t);
            }
            (Some(Op::TypeStruct), [_, id, tail @ ..]) => {
                structs.insert(*id, tail);
            }
            (Some(Op::MemberDecorate), [_, id, i, d, o]) if *d == D::Offset as u32 => {
                offsets.insert((*id, *i), *o);
            }
            (Some(Op::Constant), [_, _, id, i]) => {
                indices.insert(*id, *i);
            }
            (Some(Op::Variable), [_, ptr, id, PUSH]) => variables.push((*ptr, *id)),
            _ => {}
        }
    }
    let [(ptr, block)] = variables.as_slice() else {
        return Ok(());
    };
    let ty = ptrs
        .get(ptr)
        .ok_or_else(|| invalid("push constant pointer"))?;
    let members = structs
        .get(ty)
        .ok_or_else(|| invalid("push constant struct"))?;
    let mut fields = Vec::new();
    let mut offsets_used = BTreeSet::new();
    for (i, &ty_id) in members.iter().enumerate() {
        let (scalar, lanes) = vectors.get(&ty_id).copied().unwrap_or((ty_id, 1));
        let Some(bits @ (16 | 32)) = widths.get(&scalar).copied() else {
            return Ok(());
        };
        let width = bits / 8;
        let offset = *offsets
            .get(&(*ty, i as u32))
            .ok_or_else(|| invalid("missing push field offset"))?;
        if !(1..=4).contains(&lanes)
            || offset % width != 0
            || offset.checked_add(width * lanes).is_none()
        {
            return Err(invalid("invalid narrow push field layout"));
        }
        for k in 0..lanes {
            offsets_used.insert((offset + k * width) & !3);
        }
        fields.push(Field {
            ty: ty_id,
            scalar,
            width,
            lanes,
            offset,
        });
    }
    if !fields.iter().any(|f| f.width == 2) {
        return Ok(());
    }
    let mut new_ints = Vec::new();
    for bits in [16, 32] {
        if let std::collections::btree_map::Entry::Vacant(entry) = ints.entry(bits) {
            let id = out.id()?;
            entry.insert(id);
            new_ints.push([id, bits, 0]);
        }
    }
    let (u16_ty, u32_ty) = (ints[&16], ints[&32]);
    let physical = out.id()?;
    let physical_ptr = out.id()?;
    let existing = ptrs
        .iter()
        .find_map(|(&id, &t)| (t == u32_ty).then_some(id));
    let word_ptr = match existing {
        Some(id) => id,
        None => out.id()?,
    };
    let shift = out.id()?;
    let mut keys = BTreeMap::new();
    for offset in offsets_used {
        keys.insert(offset, out.id()?);
    }
    let mut access = BTreeMap::new();
    for (_, op, w) in instructions(words) {
        if let (Some(Op::AccessChain | Op::InBoundsAccessChain), [_, ptr, id, base, index]) =
            (op, w)
        {
            if base != block {
                continue;
            }
            let f = indices
                .get(index)
                .and_then(|i| fields.get(*i as usize))
                .ok_or_else(|| invalid("narrow push member index"))?;
            if ptrs.get(ptr) != Some(&f.ty) {
                return Err(invalid("narrow push pointer type"));
            }
            access.insert(*id, *f);
        }
    }
    let mut annotations = false;
    let mut declarations = false;
    // The private arithmetic stream can use Int16 even if the Vulkan module
    // declared only narrow storage. Public capabilities remain the originals.
    if !caps.contains(&(Capability::Int16 as u32)) {
        out.push(Op::Capability, &[Capability::Int16 as u32])?;
    }
    for (_, op, w) in instructions(words) {
        if !annotations && op.is_some_and(Op::is_type) {
            annotations = true;
            out.push(Op::Decorate, &[physical, D::Block as u32])?;
            for (i, &offset) in keys.keys().enumerate() {
                out.push(
                    Op::MemberDecorate,
                    &[physical, i as u32, D::Offset as u32, offset],
                )?;
            }
        }
        if !declarations && op == Some(Op::Function) {
            declarations = true;
            for args in &new_ints {
                out.push(Op::TypeInt, args)?;
            }
            let mut args = vec![physical];
            args.resize(keys.len() + 1, u32_ty);
            out.push(Op::TypeStruct, &args)?;
            out.push(Op::TypePointer, &[physical_ptr, PUSH, physical])?;
            if existing.is_none() {
                out.push(Op::TypePointer, &[word_ptr, PUSH, u32_ty])?;
            }
            out.push(Op::Constant, &[u32_ty, shift, 16])?;
            for (i, &index) in keys.values().enumerate() {
                out.push(Op::Constant, &[u32_ty, index, i as u32])?;
            }
            out.push(Op::Variable, &[physical_ptr, *block, PUSH])?;
        }
        match (op, w) {
            (Some(Op::Variable), [_, _, id, PUSH]) if id == block => continue,
            (Some(Op::AccessChain | Op::InBoundsAccessChain), [_, _, id, ..])
                if access.contains_key(id) =>
            {
                continue
            }
            (Some(Op::Load), [_, ty, id, p, mask @ ..]) if access.contains_key(p) => {
                let f = access[p];
                if *ty != f.ty || !matches!(mask, [] | [0]) {
                    return Err(unsupported("narrow push load type or memory operands"));
                }
                let mut args = vec![*ty, *id];
                for i in 0..f.lanes {
                    let offset = f.offset + i * f.width;
                    let ptr =
                        out.value(Op::AccessChain, word_ptr, &[*block, keys[&(offset & !3)]])?;
                    let mut v = out.value(Op::Load, u32_ty, &[ptr])?;
                    let raw = if f.width == 2 {
                        if offset & 2 != 0 {
                            v = out.value(Op::ShiftRightLogical, u32_ty, &[v, shift])?;
                        }
                        v = out.value(Op::UConvert, u16_ty, &[v])?;
                        u16_ty
                    } else {
                        u32_ty
                    };
                    if f.scalar != raw {
                        v = out.value(Op::Bitcast, f.scalar, &[v])?;
                    }
                    args.push(v);
                }
                out.push(
                    if f.lanes == 1 {
                        Op::CopyObject
                    } else {
                        Op::CompositeConstruct
                    },
                    &args,
                )?;
                continue;
            }
            (Some(Op::Name), [_, id, ..]) if access.contains_key(id) => continue,
            // Direct member loads only. Never reinterpret a whole-block load
            // or let a pointer to the original layout escape into a function.
            // A literal that happens to equal one of these IDs can only
            // produce a conservative decline.
            _ if declarations
                && w[1..]
                    .iter()
                    .any(|id| id == block || access.contains_key(id)) =>
            {
                return Err(unsupported("indirect or whole narrow push access"))
            }
            _ => {}
        }
        out.copy(w);
    }
    for (i, f) in fields.iter().enumerate() {
        notes.push(format!(
            "Push member {i} at byte {} uses {} lane(s) of {} bits, loaded from the original words",
            f.offset,
            f.lanes,
            f.width * 8
        ));
    }
    *words = out.finish();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_unsupported_load_semantics_and_escaping_pointers() {
        for op in [Op::Load, Op::CopyObject] {
            let mut w = Writer::new(&[spirv::MAGIC_NUMBER, 0x10300, 0, 50, 0]);
            w.push(Op::Capability, &[Capability::StoragePushConstant16 as u32])
                .unwrap();
            w.push(Op::MemberDecorate, &[2, 0, D::Offset as u32, 2])
                .unwrap();
            w.push(Op::TypeInt, &[1, 16, 0]).unwrap();
            w.push(Op::TypeStruct, &[2, 1]).unwrap();
            w.push(Op::TypePointer, &[3, PUSH, 2]).unwrap();
            w.push(Op::TypePointer, &[4, PUSH, 1]).unwrap();
            w.push(Op::Variable, &[3, 20, PUSH]).unwrap();
            w.push(Op::Constant, &[1, 6, 0]).unwrap();
            w.push(Op::Function, &[7, 8, 0, 9]).unwrap();
            w.push(Op::AccessChain, &[4, 21, 20, 6]).unwrap();
            if op == Op::Load {
                w.push(op, &[1, 10, 21, spirv::MemoryAccess::VOLATILE.bits()])
                    .unwrap();
            } else {
                w.push(op, &[4, 10, 21]).unwrap();
            }
            assert!(lower(&mut w.finish(), &mut Vec::new()).is_err());
        }
    }
}
