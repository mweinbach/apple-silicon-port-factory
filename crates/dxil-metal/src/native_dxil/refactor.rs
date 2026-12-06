//! Permission for optional compute floating-point transformations.
//! Keep module restrictions separate from each operation's fast-math flags.
use super::{ir::*, metadata::Metadata, stream};
use crate::bitcode::{FUNCTION_BLOCK, METADATA_BLOCK};
use std::collections::BTreeSet;

const ATTACHMENTS: u64 = 16;

// DXIL.rst, "Precise qualifier" and "Shader Flags". The DXC bitcode
// dialect encodes UnsafeAlgebra alone (HLSL) or with the other four fast
// flags. A subset such as NoNaNs does not grant refactoring permission.
pub(super) fn fast(flags: u32) -> bool {
    matches!(flags, 1 | 31)
}

pub(super) fn allowed(module: &stream::Block, md: &Metadata<'_>, flags: u64, ir: &Shader) -> bool {
    if flags & 3 != 0 || module.children(ATTACHMENTS).next().is_some() {
        return false;
    }
    let Ok(body) = module.one(FUNCTION_BLOCK) else {
        return false;
    };
    if body.children(ATTACHMENTS).next().is_none() {
        return true;
    }
    let Ok(a) = body.one(ATTACHMENTS) else {
        return false;
    };
    branch_hints(module, body, &a.records, md, ir).is_some()
}

// DXC BitcodeWriter::WriteMetadataAttachment numbers instructions from
// zero, including terminators. Attachment payloads have zero-based node
// IDs, unlike the one-based references inside a node. Only [branch] and
// [flatten] on conditional branches are independent of the math. Unknown,
// function-level, mixed or precise metadata still veto the whole function.
fn branch_hints(
    module: &stream::Block,
    body: &stream::Block,
    attachments: &[stream::Record],
    md: &Metadata<'_>,
    ir: &Shader,
) -> Option<()> {
    const NAME: &str = "dx.controlflow.hints";
    if attachments.is_empty() || body.children(METADATA_BLOCK).next().is_some() {
        return None;
    }
    // Kind numbers are local to the module. Require a unique mapping.
    let mut kinds = BTreeSet::new();
    let mut hint = None;
    for r in module
        .children(METADATA_BLOCK)
        .flat_map(|b| &b.records)
        .filter(|r| r.code == 6)
    {
        let (&id, name) = r.data.split_first()?;
        if !kinds.insert(id) {
            return None;
        }
        if name.iter().copied().eq(NAME.bytes().map(u64::from)) && hint.replace(id).is_some() {
            return None;
        }
    }
    let kind = hint?;
    // Omit DECLAREBLOCKS and debug locations exactly as in Import::body.
    let mut instructions = body
        .records
        .iter()
        .skip(1)
        .filter(|r| !matches!(r.code, 33 | 35))
        .enumerate();
    for r in attachments {
        let [id, k, node] = r.data[..] else {
            return None;
        };
        if r.code != 11 || k != kind {
            return None;
        }
        // A forward scan excludes duplicate and unsorted attachment records.
        let (_, target) = instructions.find(|&(n, _)| n as u64 == id)?;
        if target.code != 11 || target.data.len() != 3 {
            return None;
        }
        let n = node.checked_add(1)?;
        let [back, name, attribute] = *md.node(n).ok()? else {
            return None;
        };
        if back != n
            || md.string(name).ok()? != NAME
            || ir.ty(md.value(attribute).ok()?).ok()? != UINT
            || !matches!(md.uint(ir, attribute).ok()?, 1 | 2)
        {
            return None;
        }
    }
    Some(())
}

/// D3D11.3 §3.1.3 permits separate reciprocal and multiply. Only
/// consider refactorable scalar operations with dynamic divisors. Leave
/// constants to Metal and keep the operation at its original SSA site.
pub(super) fn plan_reciprocals(
    ir: &Shader,
    plan: &mut super::bindings::Plan,
    changes: &mut Vec<super::Optimization>,
) {
    if !ir.can_refactor_float || ir.disable_optimizations {
        return;
    }
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        let (Some(id), Op::Binary { code: 4, flags }) = (i.result, &i.op) else {
            continue;
        };
        if ir.values[id].ty != FLOAT
            || !fast(*flags)
            || !matches!(ir.values[i.args[1]].data, Data::Result)
        {
            continue;
        }
        plan.reciprocals.insert(id);
        changes.push(super::Optimization {
            pass: "reciprocal",
            block: i.loc.block,
            instruction: Some(i.loc.instruction),
            value: Some(id),
            reason: format!(
                "guard a fast reciprocal of v{} before a strict multiply",
                i.args[1]
            ),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::super::{decode, stream::Record};
    use super::*;
    use crate::dxbc;

    #[test]
    fn require_independent_module_kind_node_and_target_proofs() {
        let c = dxbc::Container::parse(include_bytes!("fixtures/branch_math.dxil")).unwrap();
        let b = crate::bitcode::dxil_part_bitcode(c.part(dxbc::FOURCC_DXIL).unwrap()).unwrap();
        let m = stream::module(b).unwrap();
        let md = Metadata::parse(&m).unwrap();
        let ir = decode::import(&m, &c, c.program().unwrap()).unwrap();
        assert!(ir.can_refactor_float);
        assert!(allowed(&m, &md, 16, &ir));
        for flags in 1..=3 {
            assert!(!allowed(&m, &md, 16 | flags, &ir));
        }
        let body = m.one(FUNCTION_BLOCK).unwrap();
        let original = &body.one(ATTACHMENTS).unwrap().records[0];
        let [index, kind, node] = original.data[..] else {
            panic!("expected one branch hint")
        };
        let rejects = |data| {
            assert!(branch_hints(&m, body, &[Record { code: 11, data }], &md, &ir).is_none())
        };
        rejects(vec![kind, node]);
        rejects(vec![index, kind + 1, node]);
        rejects(vec![index, kind, node, kind, node]);
        rejects(vec![index, kind, 0]);
        rejects(vec![index, kind, u64::MAX]);
        rejects(vec![0, kind, node]);
        rejects(vec![u64::MAX, kind, node]);
        let copy = || Record {
            code: 11,
            data: original.data.clone(),
        };
        assert!(branch_hints(&m, body, &[copy(), copy()], &md, &ir).is_none());
    }
}
