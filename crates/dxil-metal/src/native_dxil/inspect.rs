//! Read-only queries over the original, checked compute entry.
use super::{
    decode, dxbc, invalid, ir::Op, optimize, request, stream, unsupported, verify, Binding, Result,
};
use crate::{DescriptorRangeType as Class, RootSignature, ShaderStage};

use std::collections::HashMap;

fn compute(
    dxil: &[u8],
    root: &RootSignature,
) -> Result<(super::ir::Shader, super::bindings::Plan)> {
    let c = dxbc::Container::parse(dxil).map_err(|e| invalid(e.to_string()))?;
    request::container(dxil, &c, Some(ShaderStage::Compute))?;
    let profile = c
        .program()
        .ok_or_else(|| invalid("missing compute program"))?;
    let bytes = c
        .part(dxbc::FOURCC_DXIL)
        .and_then(crate::bitcode::dxil_part_bitcode)
        .ok_or_else(|| invalid("missing DXIL bitcode"))?;
    let mut ir = decode::import(&stream::module(bytes)?, &c, profile)?;
    let plan = verify::prepare(&mut ir, Some(root))?;
    Ok((ir, plan))
}

/// Inclusive relocation limit for each unbounded PSV declaration, keyed by
/// (class, space, first register). Use the whole matching finite root range
/// when present. Otherwise require a static bound on every selector in the
/// original verified program. As with bounded PSV, callers must obey D3D
/// descriptor indexing rules. Heap size and current bindings are never proof.
pub fn compute_descriptor_limits(
    dxil: &[u8],
    root: &RootSignature,
) -> Result<HashMap<(Class, u32, u32), u32>> {
    let (ir, plan) = compute(dxil, root)?;
    if plan
        .access
        .iter()
        .any(|a| matches!(a.binding, Binding::Heap { .. }))
    {
        return Err(unsupported("direct heap access cannot be relocated"));
    }
    let mut limits = HashMap::new();
    for (i, r) in ir.resources.iter().enumerate() {
        if r.upper.is_none() {
            let last = plan.selections.relocation_last(i)?;
            if limits
                .insert((r.class, r.space, r.register), last)
                .is_some()
            {
                return Err(invalid("duplicate unbounded compute declaration"));
            }
        }
    }
    Ok(limits)
}

/// Conservative RGBA mask for a compute texture SRV used only by loads
/// (and optional dimension queries). Check every possible selection in
/// the original verified program, before dead code or lane elimination.
/// This read-only query needs neither a compiled artifact nor a converter.
pub fn compute_texture_load_components(
    dxil: &[u8],
    root: &RootSignature,
    space: u32,
    register: u32,
) -> Result<u32> {
    let (ir, plan) = compute(dxil, root)?;
    let mut selected = vec![false; plan.access.len()];
    for (i, a) in plan
        .access
        .iter()
        .enumerate()
        .filter(|(_, a)| a.class == Class::Srv)
    {
        if matches!(a.binding, Binding::Heap { .. }) {
            return Err(unsupported(
                "direct heap access may alias the requested SRV",
            ));
        }
        let count = a
            .count
            .ok_or_else(|| unsupported("unbounded SRV selection"))?;
        if a.space == space && register.checked_sub(a.register).is_some_and(|n| n < count) {
            if a.kind.texture_component().is_none() || a.sampled || a.comparison {
                return Err(unsupported("expected a texture SRV with ordinary loads"));
            }
            selected[i] = true;
        }
    }
    let used = optimize::used_lanes(&ir);
    let mut mask = None;
    for i in ir.blocks.iter().flat_map(|b| &b.code) {
        if matches!(i.op, Op::Dx { opcode: 66, .. }) && selected[plan.handles[&i.args[0]]] {
            let id = i
                .result
                .ok_or_else(|| invalid("missing texture load result"))?;
            mask = Some(mask.unwrap_or(0) | used[id]);
        }
    }
    mask.ok_or_else(|| unsupported("no texture load from the requested SRV"))
}
