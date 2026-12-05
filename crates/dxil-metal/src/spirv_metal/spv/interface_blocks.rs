//! Reader adapter for interface blocks. Naga 30 requires an input variable
//! binding even for blocks, and *only* exports bound members of output blocks.
//! Give it explicit member locations before it can drop those outputs. Its
//! extra input binding exists only in the reader stream and is discarded by
//! interface::lower. Never serialize that private stream as Vulkan SPIR-V.

use std::collections::{BTreeMap, BTreeSet};

use spirv::StorageClass;

use super::{edit::Writer, instructions, invalid, unsupported, Error, Op, D};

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
        if let Some(prev) = assigned.insert(ty, key.clone()) {
            if prev != key {
                return Err(unsupported(
                    "different location layouts on one interface block type",
                ));
            }
            continue;
        }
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
                annotations.push((Op::MemberDecorate, vec![ty, i, D::Location as u32, loc]));
                next = Some(
                    loc.checked_add(*count)
                        .ok_or_else(|| invalid("block location overflow"))?,
                );
            } else if !member_locations.contains(&(ty, i)) {
                return Err(invalid("unbound location block member"));
            }
            for &q in &inherited {
                annotations.push((Op::MemberDecorate, vec![ty, i, q]));
            }
        }
    }
    if annotations.is_empty() {
        return Ok(());
    }
    let mut out = Writer::new(words);
    for (_, op, w) in instructions(words) {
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
