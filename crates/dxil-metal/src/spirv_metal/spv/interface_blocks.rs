//! Reader adapter for interface blocks. Naga 30 requires an input variable
//! binding even for blocks, and *only* exports bound members of output blocks.
//! Give it explicit member locations before it can drop those outputs. Its
//! extra input binding exists only in the reader stream and is discarded by
//! interface::lower. Never serialize that private stream as Vulkan SPIR-V.

use std::collections::{BTreeMap, BTreeSet};

use spirv::StorageClass;

use super::{edit::Writer, instructions, invalid, unsupported, Error, Op, D};

/// Vulkan standalone SPIR-V VUIDs 12509 and 04716. An Offset on a
/// stage input or output describes a different interface (per-task data or
/// transform feedback). Never consume it as ordinary location packing.
/// Check before a shared memory type can acquire a separate physical copy.
pub(super) fn check_offsets(words: &[u32]) -> Result<(), Error> {
    let mut offsets = BTreeSet::new();
    let mut arrays = BTreeMap::new();
    let mut interfaces = BTreeMap::new();
    for (_, op, w) in instructions(words) {
        match (op, w) {
            (Some(Op::Decorate), [_, id, d, _]) | (Some(Op::MemberDecorate), [_, id, _, d, _])
                if *d == D::Offset as u32 =>
            {
                offsets.insert(*id);
            }
            (Some(Op::TypeArray | Op::TypeRuntimeArray), [_, id, base, ..]) => {
                // Types are declared before they are used.
                arrays.insert(*id, arrays.get(base).copied().unwrap_or(*base));
            }
            (Some(Op::TypePointer), [_, id, space, ty])
                if matches!(
                    StorageClass::from_u32(*space),
                    Some(StorageClass::Input | StorageClass::Output)
                ) =>
            {
                interfaces.insert(*id, arrays.get(ty).copied().unwrap_or(*ty));
            }
            (Some(Op::Variable), [_, ptr, id, ..])
                if interfaces
                    .get(ptr)
                    .is_some_and(|ty| offsets.contains(ty) || offsets.contains(id)) =>
            {
                return Err(unsupported(format!(
                    "stage interface Offset on %{id} requires per-task data or transform feedback"
                )));
            }
            _ => {}
        }
    }
    Ok(())
}

pub(super) fn for_reader(words: &mut Vec<u32>) -> Result<(), Error> {
    let mut structs = BTreeMap::new();
    let mut pointers = BTreeMap::new();
    let mut locations = BTreeMap::new();
    let mut qualifiers = BTreeMap::<u32, Vec<u32>>::new();
    let mut member_locations = BTreeSet::new();
    let mut widths = BTreeMap::<u32, u32>::new();
    let mut lengths = BTreeMap::new();
    let mut variables = Vec::new();
    for (_, op, w) in instructions(words) {
        match (op, w) {
            (Some(Op::Decorate), [_, id, d, loc]) if *d == D::Location as u32 => {
                locations.insert(*id, *loc);
            }
            (Some(Op::Decorate), [_, id, d])
                if matches!(
                    D::from_u32(*d),
                    Some(D::Flat | D::NoPerspective | D::Centroid | D::Sample)
                ) =>
            {
                qualifiers.entry(*id).or_default().push(*d);
            }
            (Some(Op::MemberDecorate), [_, id, i, d, _]) if *d == D::Location as u32 => {
                member_locations.insert((*id, *i));
            }
            (Some(Op::TypeFloat | Op::TypeInt), [_, id, n, ..]) if *n <= 32 => {
                widths.insert(*id, 1);
            }
            (Some(Op::TypeVector), [_, id, ty, _]) if widths.get(ty) == Some(&1) => {
                widths.insert(*id, 1);
            }
            (Some(Op::TypeMatrix), [_, id, col, n]) if widths.get(col) == Some(&1) => {
                widths.insert(*id, *n);
            }
            (Some(Op::Constant), [_, _, id, n]) => {
                lengths.insert(*id, *n);
            }
            (Some(Op::TypeArray), [_, id, ty, n]) => {
                if let Some(count) = widths
                    .get(ty)
                    .zip(lengths.get(n))
                    .and_then(|(a, b)| a.checked_mul(*b))
                {
                    widths.insert(*id, count);
                }
            }
            (Some(Op::TypeStruct), [_, id, rest @ ..]) => {
                structs.insert(*id, rest);
            }
            (Some(Op::TypePointer), [_, id, s, ty])
                if matches!(
                    StorageClass::from_u32(*s),
                    Some(StorageClass::Input | StorageClass::Output)
                ) && structs.contains_key(ty) =>
            {
                pointers.insert(*id, (*ty, *s == StorageClass::Input as u32));
            }
            (Some(Op::Variable), [_, ptr, id, ..]) if pointers.contains_key(ptr) => {
                variables.push((*id, pointers[ptr]));
            }
            _ => {}
        }
    }
    let mut annotations = Vec::new();
    let mut assigned = BTreeMap::new();
    let mut clones = BTreeMap::new();
    let mut out = Writer::new(words);
    let mut remove = BTreeSet::new();
    for (id, (ty, input)) in variables {
        let members = structs[&ty];
        let base = locations.get(&id).copied();
        if base.is_none()
            && !members
                .iter()
                .enumerate()
                .any(|(i, _)| member_locations.contains(&(ty, i as u32)))
        {
            continue;
        }
        let inherited = qualifiers.get(&id).cloned().unwrap_or_default();
        if input && base.is_none() {
            annotations.push((Op::Decorate, vec![id, D::Location as u32, 0]));
        } else if !input {
            remove.insert(id);
        }
        let key = (base, inherited.clone());
        // Locations belong to the interface variable. When two variables
        // share a logical type but not their locations, give only the second
        // boundary its own member decorations. Whole loads/stores convert by
        // member. Access chains still point at the unchanged member types.
        let target = match assigned.get(&ty) {
            Some(prev) if *prev == key => continue,
            Some(_) => {
                let clone = out.id()?;
                clones.insert(id, (ty, clone));
                clone
            }
            None => {
                assigned.insert(ty, key);
                ty
            }
        };
        let mut next = base;
        for (i, &member) in members.iter().enumerate() {
            let i = i as u32;
            if let Some(loc) = next {
                if member_locations.contains(&(ty, i)) {
                    return Err(invalid("both member and variable locations"));
                }
                let count = widths
                    .get(&member)
                    .ok_or_else(|| unsupported("nested or wide interface block member"))?;
                annotations.push((Op::MemberDecorate, vec![target, i, D::Location as u32, loc]));
                next = Some(
                    loc.checked_add(*count)
                        .ok_or_else(|| invalid("block location overflow"))?,
                );
            } else if !member_locations.contains(&(ty, i)) {
                return Err(invalid("unbound location block member"));
            }
            for &q in &inherited {
                annotations.push((Op::MemberDecorate, vec![target, i, q]));
            }
        }
    }
    if annotations.is_empty() {
        return Ok(());
    }
    for (_, op, w) in instructions(words) {
        match (op, w) {
            (Some(Op::Decorate | Op::MemberDecorate | Op::MemberName), [_, ty, tail @ ..]) => {
                for &(original, clone) in clones.values() {
                    if original == *ty {
                        let mut args = vec![clone];
                        args.extend_from_slice(tail);
                        out.push(op.unwrap(), &args)?;
                    }
                }
            }
            (Some(Op::Variable), [_, _, id, space, init @ ..]) if clones.contains_key(id) => {
                if !init.is_empty() {
                    return Err(unsupported("initializer on relocated interface block"));
                }
                let (old, new) = clones[id];
                let mut args = vec![new];
                args.extend_from_slice(structs[&old]);
                out.push(Op::TypeStruct, &args)?;
                let ptr = out.id()?;
                out.push(Op::TypePointer, &[ptr, *space, new])?;
                out.push(Op::Variable, &[ptr, *id, *space])?;
                continue;
            }
            (Some(Op::Load), [_, ty, id, var, access @ ..]) if clones.contains_key(var) => {
                let (old, new) = clones[var];
                if *ty != old {
                    return Err(invalid("interface block load type"));
                }
                let value = out.id()?;
                let mut args = vec![new, value, *var];
                args.extend_from_slice(access);
                out.push(Op::Load, &args)?;
                reconstruct(&mut out, structs[&old], old, *id, value)?;
                continue;
            }
            (Some(Op::Store), [_, var, value, access @ ..]) if clones.contains_key(var) => {
                let (old, new) = clones[var];
                let converted = out.id()?;
                reconstruct(&mut out, structs[&old], new, converted, *value)?;
                let mut args = vec![*var, converted];
                args.extend_from_slice(access);
                out.push(Op::Store, &args)?;
                continue;
            }
            _ => {}
        }
        if op.is_some_and(Op::is_type) {
            for (op, args) in annotations.drain(..) {
                out.push(op, &args)?;
            }
        }
        if matches!((op,w),(Some(Op::Decorate),[_,id,d,_]) if *d==D::Location as u32 && remove.contains(id))
        {
            continue;
        }
        out.copy(w);
    }
    *words = out.finish();
    Ok(())
}

fn reconstruct(
    out: &mut Writer,
    members: &[u32],
    ty: u32,
    id: u32,
    value: u32,
) -> Result<(), Error> {
    let mut args = vec![ty, id];
    for (i, &member) in members.iter().enumerate() {
        args.push(out.value(Op::CompositeExtract, member, &[value, i as u32])?);
    }
    out.push(Op::CompositeConstruct, &args)
}
