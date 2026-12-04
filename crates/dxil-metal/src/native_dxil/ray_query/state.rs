//! DXIL encodes a RayQuery as an i32, but it denotes mutable thread-local
//! storage. Verify its provenance and initialization separately from i32 SSA.
use super::super::ir::*;
use super::{invalid, is_opcode, unsupported, uses_queries, Result, ALLOCATE};
use std::collections::BTreeMap;

/// DXR permits +infinity as an extent. Metal needs finite coordinates.
/// As with run-time flags, the caller supplies valid values for dynamic inputs.
pub(super) fn check_ray(ir: &Shader, ray: &[Id]) -> Result<()> {
    let mut bounds = [None; 2];
    for (n, &id) in ray.iter().enumerate() {
        if matches!(ir.value(id)?.data, Data::Result) {
            continue;
        }
        let x = f32::from_bits(ir.uint(id)?);
        if x.is_nan() {
            return Err(invalid("NaN in TraceRayInline ray"));
        }
        if n == 3 || n == 7 {
            if x < 0.0 {
                return Err(invalid("negative TraceRayInline extent"));
            }
            bounds[n / 4] = Some(x);
        } else if !x.is_finite() {
            return Err(unsupported("non-finite TraceRayInline origin or direction"));
        }
    }
    if matches!(bounds, [Some(min), Some(max)] if min > max) {
        return Err(invalid("TraceRayInline TMin exceeds TMax"));
    }
    Ok(())
}

pub(super) fn check_flags(flags: u32) -> Result<()> {
    // DXR 1.1. SKIP_CLOSEST_HIT_SHADER (8) remains observable via RayFlags
    // even though an inline query never invokes a closest-hit shader.
    if flags & !0x3ff != 0 {
        return Err(unsupported(format!(
            "RayQuery flags outside DXR 1.1: {flags:#x}"
        )));
    }
    // At most one force/cull opacity flag, at most one facing cull or
    // skip-triangles flag, and never skip both geometry types.
    if [0xc3, 0x130, 0x300]
        .iter()
        .any(|group| (flags & group).count_ones() > 1)
    {
        return Err(invalid(format!(
            "mutually exclusive RayQuery flags {flags:#x}"
        )));
    }
    Ok(())
}

fn opcode(i: &Inst) -> Option<u32> {
    match i.op {
        Op::Dx { opcode, .. } if is_opcode(opcode) => Some(opcode),
        _ => None,
    }
}

/// Called after CFG, signature and operand verification. Each allocation must
/// be used directly. A phi, arithmetic, memory spill or return of its numerical
/// ID would lose identity in Metal. Never manufacture a handle from an integer.
pub(crate) fn verify_queries(ir: &Shader, reachable: &[bool]) -> Result<()> {
    if !uses_queries(ir) {
        return Ok(());
    }
    let mut allocations = BTreeMap::new();
    for (b, block) in ir.blocks.iter().enumerate() {
        for i in &block.code {
            if opcode(i) == Some(ALLOCATE) {
                let id = i
                    .result
                    .ok_or_else(|| invalid("RayQuery allocation without a result"))?;
                allocations.insert(id, (b, ir.uint(i.args[0])?));
            }
        }
    }
    for block in &ir.blocks {
        for i in &block.code {
            let op = opcode(i);
            for (n, &arg) in i.args.iter().enumerate() {
                if n == 0 && op.is_some_and(|o| o != ALLOCATE) {
                    let &(_, fixed) = allocations.get(&arg).ok_or_else(|| {
                        invalid(format!(
                            "RayQuery operand %{arg} must come directly from allocateRayQuery"
                        ))
                        .at(i.loc)
                    })?;
                    if op == Some(179) && !matches!(ir.value(i.args[2])?.data, Data::Result) {
                        check_flags(fixed | ir.uint(i.args[2])?).map_err(|e| e.at(i.loc))?;
                    }
                } else if allocations.contains_key(&arg) {
                    return Err(
                        unsupported(format!("RayQuery %{arg} escapes through {:?}", i.op))
                            .at(i.loc),
                    );
                }
            }
        }
        if let Some(id) = block
            .exit
            .operand()
            .filter(|id| allocations.contains_key(id))
        {
            return Err(invalid(format!("RayQuery %{id} used as a branch operand")));
        }
    }
    for (id, (block, _)) in allocations {
        if reachable[block] {
            verify_initialization(ir, id, block)?;
        }
    }
    Ok(())
}

/// Follow each possible initialization state through joins and back edges.
/// Two arms can trace different scenes into the same query. A second Trace
/// invalidates prior hit data. As in DXR the caller must read candidate and
/// committed attributes only for the corresponding live intersection kind.
fn verify_initialization(ir: &Shader, id: Id, start: usize) -> Result<()> {
    const ALLOCATED: u8 = 1;
    const TRACED: u8 = 2;
    const ADVANCED: u8 = 4;
    let mut seen = vec![0u8; ir.blocks.len()];
    let mut work = vec![(start, ALLOCATED)];
    while let Some((b, mut state)) = work.pop() {
        if seen[b] & state != 0 {
            continue;
        }
        seen[b] |= state;
        let block = &ir.blocks[b];
        for i in &block.code {
            if i.result == Some(id) {
                state = ALLOCATED;
                continue;
            }
            let Some(op) = opcode(i) else { continue };
            if i.args[0] != id {
                continue;
            }
            match op {
                179 => state = TRACED,
                _ if state == ALLOCATED => {
                    return Err(unsupported(format!(
                        "RayQuery %{id} opcode {op} can execute before TraceRayInline"
                    ))
                    .at(i.loc))
                }
                180 => state = ADVANCED,
                // Abort, status, flags, the original ray and current TMax
                // are all valid immediately after TraceRayInline.
                181 | 184 | 195..=198 | 200 => {}
                _ if state != ADVANCED => {
                    return Err(unsupported(format!(
                        "RayQuery %{id} opcode {op} can execute before Proceed"
                    ))
                    .at(i.loc))
                }
                _ => {}
            }
        }
        work.extend(block.exit.targets().into_iter().map(|to| (to, state)));
    }
    Ok(())
}
