//! Permission for optional compute floating-point transformations.
//! Keep module restrictions separate from each operation's fast-math flags.
use super::{ir::*, metadata::Metadata, stream};
use crate::bitcode::{FUNCTION_BLOCK, METADATA_BLOCK};
use std::collections::BTreeSet;

const ATTACHMENTS: u64 = 16;
pub(super) mod scopes;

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
    independent_tags(module, body, &a.records, md, ir).is_some()
}

/// Collect original instruction locations tagged with `!dx.precise` metadata.
/// Uses the same record numbering as `decode::Import::body` (skipping debug
/// location records 33 and 35, counting terminators).
pub(super) fn precise_locations(module: &stream::Block) -> BTreeSet<Location> {
    let mut out = BTreeSet::new();
    let Some(precise_kind) = module
        .children(METADATA_BLOCK)
        .flat_map(|b| &b.records)
        .filter(|r| r.code == 6)
        .find_map(|r| {
            let (&id, name) = r.data.split_first()?;
            name.iter()
                .copied()
                .eq(b"dx.precise".iter().copied().map(u64::from))
                .then_some(id)
        })
    else {
        return out;
    };
    let Ok(body) = module.one(FUNCTION_BLOCK) else {
        return out;
    };
    let mut ordinals = BTreeSet::new();
    for block in body.children(ATTACHMENTS) {
        for r in &block.records {
            if r.code != 11 || r.data.len() < 3 || r.data.len() % 2 == 0 {
                continue;
            }
            if r.data[1..]
                .chunks_exact(2)
                .any(|pair| pair[0] == precise_kind)
            {
                ordinals.insert(r.data[0]);
            }
        }
    }
    if ordinals.is_empty() {
        return out;
    }
    let mut block_idx = 0usize;
    let mut inst_idx = 0usize;
    let mut ord = 0u64;
    for r in body.records.iter().skip(1) {
        if matches!(r.code, 33 | 35) {
            continue;
        }
        let is_term = matches!(r.code, 10..=12 | 15);
        if !is_term && ordinals.contains(&ord) {
            out.insert(Location {
                block: block_idx,
                instruction: inst_idx,
            });
        }
        ord += 1;
        if is_term {
            block_idx += 1;
            inst_idx = 0;
        } else {
            inst_idx += 1;
        }
    }
    out
}

// DXC BitcodeWriter::WriteMetadataAttachment numbers instructions from
// zero, including terminators. Attachment payloads have zero-based node
// IDs, unlike the one-based references inside a node. Recognize branch
// hints on conditional branches and scalar alias tags on ordinary loads.
// Unknown, function-level, multiple or precise tags veto the whole function.
fn independent_tags(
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
    let mut alias = None;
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
        if name
            .iter()
            .copied()
            .eq(b"tbaa".iter().copied().map(u64::from))
            && alias.replace(id).is_some()
        {
            return None;
        }
    }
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
        if r.code != 11 {
            return None;
        }
        // A forward scan excludes duplicate and unsorted attachment records.
        let (_, target) = instructions.find(|&(n, _)| n as u64 == id)?;
        let n = node.checked_add(1)?;
        if Some(k) == alias {
            // FUNC_CODE_INST_LOAD. Import has already checked type,
            // alignment, address space and the nonvolatile flag.
            if target.code != 20 {
                return None;
            }
            scalar_tag(md, ir, n, "float")?;
            continue;
        }
        if Some(k) != hint || target.code != 11 || target.data.len() != 3 {
            return None;
        }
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

// Accept the requested canonical scalar tag emitted by DXC. This
// metadata is not used to reorder, remove or speculate a load. It has
// no authority over floating point precision. Check a fixed node chain
// without following arbitrary parent links or trusting local kind IDs.
fn scalar_tag(md: &Metadata<'_>, ir: &Shader, id: u64, kind: &str) -> Option<()> {
    let [base, access, offset] = *md.node(id).ok()? else {
        return None;
    };
    let [name, parent, field_offset] = *md.node(base).ok()? else {
        return None;
    };
    let [parent_name, root, parent_offset] = *md.node(parent).ok()? else {
        return None;
    };
    let [root_name] = *md.node(root).ok()? else {
        return None;
    };
    if base != access
        || md.string(name).ok()? != kind
        || md.string(parent_name).ok()? != "omnipotent char"
        || md.string(root_name).ok()? != "Simple C/C++ TBAA"
    {
        return None;
    }
    for key in [offset, field_offset, parent_offset] {
        let value = md.value(key).ok()?;
        if ir.ty(value).ok()? != ULONG || ir.bits(value).ok()? != 0 {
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
    unit_ratio: bool,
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
        if unit_ratio && matches!(ir.values[i.args[0]].data, Data::Bits(0x3f80_0000)) {
            plan.unit_ratios.insert(id);
            changes.push(super::Optimization::inst(
                "unit_ratio",
                i,
                "use a protected reciprocal with signed endpoints for a unit numerator",
            ));
        }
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
            assert!(independent_tags(&m, body, &[Record { code: 11, data }], &md, &ir).is_none())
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
        assert!(independent_tags(&m, body, &[copy(), copy()], &md, &ir).is_none());
    }

    #[test]
    fn load_tags_cannot_mask_precise_calls_or_change_target_kind() {
        for (input, allowed_math) in [
            (include_bytes!("fixtures/mad_table.dxil").as_slice(), true),
            (
                include_bytes!("fixtures/mad_table.precise.dxil").as_slice(),
                false,
            ),
        ] {
            let c = dxbc::Container::parse(input).unwrap();
            let bits =
                crate::bitcode::dxil_part_bitcode(c.part(dxbc::FOURCC_DXIL).unwrap()).unwrap();
            let m = stream::module(bits).unwrap();
            let md = Metadata::parse(&m).unwrap();
            let ir = decode::import(&m, &c, c.program().unwrap()).unwrap();
            assert_eq!(ir.can_refactor_float, allowed_math);
            let body = m.one(FUNCTION_BLOCK).unwrap();
            let tags = &body.one(ATTACHMENTS).unwrap().records;
            assert_eq!(tags.len() == 1, allowed_math);
            let [load, kind, node] = tags[0].data[..] else {
                panic!("expected a single attachment on the load");
            };
            let check =
                |data| independent_tags(&m, body, &[Record { code: 11, data }], &md, &ir).is_some();
            assert!(check(vec![load, kind, node]));
            assert!(!check(vec![load + 1, kind, node]));
            assert!(!check(vec![load, kind, node + 1]));
            assert!(!check(vec![load, kind, u64::MAX]));
            assert!(!check(vec![load, kind, node, kind, node]));
            assert!(!check(vec![load, u64::MAX, node]));
            assert_eq!(allowed(&m, &md, 0, &ir), allowed_math);
        }
    }
}
