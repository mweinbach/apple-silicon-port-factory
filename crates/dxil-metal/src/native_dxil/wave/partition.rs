//! SM 6.5 partitioned waves. Keep every invocation's shuffles converged.
//! In particular, looping only over *this* lane's prefix would retire source
//! lanes early, making their values unavailable to later lanes.
use super::*;

pub(super) fn check(
    ir: &Shader,
    i: &Inst,
    op: u32,
    signature: impl Fn(&str, Ty, &[Ty]) -> Result<()>,
) -> Result<()> {
    if op == 167 {
        return signature(
            "waveMultiPrefixBitCount",
            UINT,
            &[BOOL, UINT, UINT, UINT, UINT],
        );
    }
    let (t, suffix) = overload(ir, i)?;
    if t == BOOL {
        return Err(invalid("partitioned wave operation on i1"));
    }
    if op == 165 {
        signature(&format!("waveMatch.{suffix}"), Ty::Mask, &[t])?;
        if t == FLOAT {
            return Err(unsupported("floating WaveMatch for signed zero and NaN"));
        }
        return Ok(());
    }
    signature(
        &format!("waveMultiPrefixOp.{suffix}"),
        t,
        &[t, UINT, UINT, UINT, UINT, BYTE, BYTE],
    )?;
    let kind = immediate(ir, i.args[5], 4, "multi-prefix kind")?;
    let sign = immediate(ir, i.args[6], 1, "multi-prefix signedness")?;
    if t == FLOAT && (sign != 0 || !matches!(kind, 0 | 4)) {
        return Err(invalid("invalid floating multi-prefix operation"));
    }
    Ok(())
}

pub(super) fn expression(s: &mut String, ir: &Shader, i: &Inst, op: u32) -> Result<String> {
    let v = |n: usize| value(ir, i.args[n]);
    let x = v(0)?;
    let active = mask("simd_active_threads_mask()");
    if op == 165 {
        // Remove one whole equivalence class each iteration. The leader
        // compares equal to itself, so at least one bit is always removed.
        writeln!(s, "    ulong remaining = {active}, mine = 0ul;").unwrap();
        s.push_str("    while (remaining != 0ul) {\n");
        writeln!(
            s,
            "      bool same = {x} == simd_broadcast({x}, ushort(ctz(remaining)));"
        )
        .unwrap();
        s.push_str("      ulong peers = remaining & ulong(simd_ballot(same));\n      if (same) mine = peers;\n      remaining &= ~peers;\n    }\n");
        return Ok(words("mine"));
    }
    // Ignore mask bits above the SIMD width and any inactive members. Metal
    // has at most 64 voting lanes, so DXIL words 2 and 3 never contribute.
    writeln!(
        s,
        "    ulong prior = (ulong({}) | (ulong({}) << 32)) & ((1ul << pf_lane) - 1ul);",
        v(1)?,
        v(2)?
    )
    .unwrap();
    if op == 167 {
        return Ok(format!("uint(popcount(ulong(simd_ballot({x})) & prior))"));
    }
    let (symbol, identity) = [("+", "0"), ("&", "~0u"), ("|", "0"), ("^", "0"), ("*", "1")]
        [ir.uint(i.args[5])? as usize];
    let ty = if ir.ty(i.args[0])? == FLOAT {
        "float"
    } else {
        "uint"
    };
    // DXIL requires disjoint partitions after masking inactive lanes. Each
    // lane's nearest predecessor therefore links to the same partition.
    // Double the inclusive prefix length at every step, including across
    // holes. A finished lane reads itself so it can still serve later lanes.
    // Reading the predecessor's final prefix avoids folding an extra identity
    // into a nonempty floating prefix (in particular a single negative zero).
    writeln!(
        s,
        "    prior &= {active};
    uint prev = prior == 0ul ? pf_width : 63u - uint(clz(prior));
    uint parent = prev;
    {ty} acc = {x};
    for (uint step = 1u; step < pf_width; step <<= 1u) {{
      ushort src = ushort(parent < pf_width ? parent : pf_lane);
      {ty} earlier = simd_shuffle(acc, src);
      uint before = simd_shuffle(parent, src);
      if (parent < pf_width) {{
        acc = earlier {symbol} acc;
        parent = before;
      }}
    }}
    {ty} prefix = simd_shuffle(acc, ushort(prev < pf_width ? prev : pf_lane));"
    )
    .unwrap();
    Ok(format!("prev < pf_width ? prefix : {ty}({identity})"))
}
