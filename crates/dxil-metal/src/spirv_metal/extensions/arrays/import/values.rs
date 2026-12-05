//! A Metal buffer-table entry holds a pointer. Naga 30.0.1 dereferences
//! that pointer for member access, but emits the pointer itself for a whole
//! block load or store. If an access selects a sized block directly, put
//! its original logical type at offset zero of a single-member container.
//! Index through this member before the original operation. The member has
//! the same alignment and footprint as its container, and whole-value
//! operations now refer to the pointee in both directions.

use super::*;

pub(super) fn lower(
    words: &mut Vec<u32>,
    d: &Declarations,
    block_ptrs: &BTreeSet<u32>,
) -> Result<(), Error> {
    if block_ptrs.is_empty() {
        return Ok(());
    }
    let mut integer = None;
    let mut unsized_blocks = BTreeSet::new();
    let mut tables = BTreeMap::new();
    let mut selected = BTreeSet::new();
    for (_, op, w) in instructions(words) {
        match (op, w) {
            (Some(Op::TypeInt), [_, id, 32, _]) => integer = Some(*id),
            (Some(Op::TypeStruct), [_, block, .., last])
                if matches!(d.arrays.get(last), Some((_, None))) =>
            {
                // A block with a runtime tail cannot be copied as a value.
                // Keep its final member visible to OpArrayLength.
                unsized_blocks.insert(*block);
            }
            (Some(Op::AccessChain | Op::InBoundsAccessChain), [_, _, _, base, _])
                if tables.contains_key(base) =>
            {
                selected.insert(tables[base]);
            }
            (
                Some(
                    Op::Variable
                    | Op::FunctionParameter
                    | Op::CopyObject
                    | Op::FunctionCall
                    | Op::Select
                    | Op::Phi
                    | Op::AccessChain
                    | Op::InBoundsAccessChain,
                ),
                [_, ptr, id, ..],
            ) if block_ptrs.contains(ptr) => {
                tables.insert(*id, d.pointers[ptr].1);
            }
            _ => {}
        }
    }
    let mut out = Writer::new(words);
    let mut wrappers = BTreeMap::new();
    for array in selected {
        if !unsized_blocks.contains(&d.arrays[&array].0) {
            wrappers.insert(array, out.id()?);
        }
    }
    if wrappers.is_empty() {
        return Ok(());
    }
    let mut annotated = false;
    let mut constants = false;
    let zero = out.id()?;
    for (_, op, w) in instructions(words) {
        if !annotated && op.is_some_and(Op::is_type) {
            for &wrapper in wrappers.values() {
                out.push(Op::MemberDecorate, &[wrapper, 0, D::Offset as u32, 0])?;
            }
            annotated = true;
        }
        if !constants && op == Some(Op::Function) {
            let ty = if let Some(ty) = integer {
                ty
            } else {
                let ty = out.id()?;
                out.push(Op::TypeInt, &[ty, 32, 0])?;
                ty
            };
            out.push(Op::Constant, &[ty, zero, 0])?;
            constants = true;
        }
        match (op, w) {
            (Some(kind @ (Op::TypeArray | Op::TypeRuntimeArray)), [_, array, block, len @ ..])
                if wrappers.contains_key(array) =>
            {
                let wrapper = wrappers[array];
                out.push(Op::TypeStruct, &[wrapper, *block])?;
                let mut args = vec![*array, wrapper];
                args.extend_from_slice(len);
                out.push(kind, &args)?;
            }
            (Some(kind @ (Op::AccessChain | Op::InBoundsAccessChain)), [_, _, _, base, _, ..])
                if tables.get(base).is_some_and(|a| wrappers.contains_key(a)) =>
            {
                let mut args = w[1..].to_vec();
                args.insert(4, zero);
                out.push(kind, &args)?;
            }
            _ => out.copy(w),
        }
    }
    *words = out.finish();
    Ok(())
}
