//! OpCopyLogical transfers values between distinct array/struct declarations.
//! A bit copy would also copy padding and can read the wrong member offsets.
//! Reconstruct only at levels where the source and destination types differ.

use std::collections::BTreeMap;

use super::{edit::Writer, instructions, invalid, unsupported, Error, Op};

#[derive(Clone, Copy)]
enum Members<'a> {
    Struct(&'a [u32]),
    Array(u32, usize),
}

impl Members<'_> {
    fn len(self) -> usize {
        match self {
            Self::Struct(s) => s.len(),
            Self::Array(_, n) => n,
        }
    }
    fn at(self, i: usize) -> u32 {
        match self {
            Self::Struct(s) => s[i],
            Self::Array(t, _) => t,
        }
    }
}

fn copy(
    out: &mut Writer,
    members: &BTreeMap<u32, Members<'_>>,
    from: (u32, u32),
    to: (u32, u32),
    depth: u32,
) -> Result<(), Error> {
    let (src, value) = from;
    let (dst, result) = to;
    if depth > 32 {
        return Err(unsupported("deeply nested OpCopyLogical"));
    }
    let mismatch = || {
        invalid(format!(
            "OpCopyLogical types %{src} and %{dst} do not logically match"
        ))
    };
    let (a, b) = members
        .get(&src)
        .zip(members.get(&dst))
        .ok_or_else(mismatch)?;
    if src == dst || std::mem::discriminant(a) != std::mem::discriminant(b) || a.len() != b.len() {
        return Err(mismatch());
    }
    if a.len() > u16::MAX as usize - 3 {
        return Err(unsupported("oversized OpCopyLogical aggregate"));
    }
    let mut args = vec![dst, result];
    for i in 0..a.len() {
        let (s, d) = (a.at(i), b.at(i));
        let element = out.value(Op::CompositeExtract, s, &[value, i as u32])?;
        args.push(if s == d {
            element
        } else {
            let nested = out.id()?;
            copy(out, members, (s, element), (d, nested), depth + 1)?;
            nested
        });
    }
    out.push(Op::CompositeConstruct, &args)
}

pub(in crate::spirv_metal) fn lower(words: &mut Vec<u32>) -> Result<(), Error> {
    if !instructions(words).any(|(_, o, _)| o == Some(Op::CopyLogical)) {
        return Ok(());
    }
    let mut lengths = BTreeMap::new();
    let mut members = BTreeMap::new();
    let mut types = BTreeMap::new();
    let mut out = Writer::new(words);
    for (_, op, w) in instructions(words) {
        match (op, w) {
            (Some(Op::TypeStruct), [_, id, tail @ ..]) => {
                members.insert(*id, Members::Struct(tail));
            }
            (Some(Op::TypeArray), [_, id, base, n]) => {
                if let Some(&length) = lengths.get(n) {
                    members.insert(*id, Members::Array(*base, length));
                }
            }
            (Some(Op::Constant), [_, _, id, n]) => {
                lengths.insert(*id, *n as usize);
            }
            (Some(Op::CopyLogical), [_, ty, id, value]) => {
                let src = *types.get(value).ok_or_else(|| {
                    unsupported(format!("unresolved OpCopyLogical source %{value}"))
                })?;
                copy(&mut out, &members, (src, *value), (*ty, *id), 0)?;
                types.insert(*id, *ty);
                continue;
            }
            (Some(Op::CopyLogical), _) => return Err(invalid("malformed OpCopyLogical")),
            (
                Some(
                    Op::Load
                    | Op::CompositeConstruct
                    | Op::CompositeExtract
                    | Op::CompositeInsert
                    | Op::Phi
                    | Op::Select
                    | Op::FunctionParameter
                    | Op::FunctionCall
                    | Op::CopyObject
                    | Op::ConstantComposite
                    | Op::ConstantNull
                    | Op::Undef,
                ),
                [_, ty, id, ..],
            ) => {
                types.insert(*id, *ty);
            }
            _ => {}
        }
        out.copy(w);
    }
    *words = out.finish();
    Ok(())
}
