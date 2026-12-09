//! A compiler can fully unroll a fixed-size reduction, leaving no backedge.
//! A group of instructions seeds independent accumulators. Subsequent groups
//! must update the same registers in the same order at consecutive addresses.
//! The first group may read one common seed, even a later destination.
use super::*;

pub(super) fn memory(op: &FastOp) -> bool {
    matches!(op.kind, K_VINT_RM | K_VSHUF_RM)
        && vector::full_width(op)
        && Binary::parse(op).is_some()
}

fn lhs(op: &FastOp) -> usize {
    (op.imm >> 8) as usize & 15
}

pub(super) fn plan(ops: &[FastOp]) -> Option<u16> {
    if !(5..=BLK_MAX_INSNS).contains(&ops.len()) {
        return None;
    }
    // Only a short setup can precede the first memory operation. A
    // partially supported setup may stop at any instruction at runtime.
    let setup = ops.iter().take(9).position(memory)?;
    if ops[..setup].iter().any(|op| {
        !matches!(
            op.kind,
            K_NOP
                | K_PUSH_R
                | K_LEA
                | K_MOV_RR
                | K_MOV_RI
                | K_MOV_RM
                | K_MOVZX_RR
                | K_ALU_RR
                | K_ALU_RI
                | K_MOVD_XG
                | K_VBROADCAST
                | K_VSHUF_RR
                | K_VSHUF_RM
                | K_VST
        )
    }) {
        return None;
    }
    let run = &ops[setup..];
    let first = &run[0];
    let start = Address::new(first)?;
    let bytes = 1u64 << (first.w >> 4);
    for lanes in [1, 2, 4] {
        let mut n = 0;
        let mut written = 0u16;
        for pair in run.windows(2) {
            let op = &pair[0];
            if pair[1].kind == K_GENERIC
                || op.r0 >= 16
                || (op.kind, op.w, op.x) != (first.kind, first.w, first.x)
                || !Address::new(op).is_some_and(|a| a.follows(&start, n as u64 * bytes))
            {
                break;
            }
            if n < lanes {
                // Read all seeds together only when no earlier instruction
                // in this group could have overwritten any of them.
                if written & ((1 << op.r0) | (1 << lhs(op))) != 0 {
                    break;
                }
                written |= 1 << op.r0;
            } else if op.r0 != run[n % lanes].r0 || lhs(op) != op.r0 as usize {
                break;
            }
            n += 1;
        }
        let groups = n / lanes;
        if groups >= 2 && groups * lanes >= 4 {
            let len = setup + n;
            return Some(u16::from_le_bytes([
                len as u8,
                setup as u8 | ((lanes.trailing_zeros() as u8) << 5),
            ]));
        }
    }
    None
}

#[inline(never)]
pub(super) unsafe fn run(cpu: &mut Cpu, ops: &[FastOp], data: u16) -> usize {
    let meta = data.to_le_bytes()[1];
    let setup = usize::from(meta & 31);
    if !mem::tso() || !mem::tso_vec() {
        return 0;
    }
    if setup != 0 {
        let done = unsafe { frame::run(cpu, &ops[..=setup]) };
        if done != setup {
            return done;
        }
    }
    let run = &ops[setup..];
    let first = &run[0];
    let input = Input::parse(first).expect("checked full-width vector input");
    let kind = Binary::parse(first).expect("checked integer vector operation");
    let addr = cpu.faddr(first);
    if !is_valid_guest_range(addr, run.len() * usize::from(input.bytes)) {
        return setup;
    }
    let mode = first.w & 3;
    macro_rules! reduce {
        ($lanes:literal) => {{
            let mut sums: [(u128, u128); $lanes] = core::array::from_fn(|i| {
                let src = lhs(&run[i]);
                (cpu.xmm[src], cpu.ymm_hi[src])
            });
            unsafe {
                input.fold(
                    &mut sums,
                    addr as usize,
                    (run.len() / $lanes) as u32,
                    kind,
                    mode == VM_V256,
                )
            };
            for (op, (lo, hi)) in run.iter().zip(sums) {
                vector::put(cpu, op.r0, mode, lo, hi);
            }
        }};
    }
    match meta >> 5 {
        0 => reduce!(1),
        1 => reduce!(2),
        2 => reduce!(4),
        _ => unreachable!(),
    }
    let lanes = 1 << (meta >> 5);
    let whole = run.len() / lanes * lanes;
    for (i, op) in run.iter().enumerate().skip(whole) {
        unsafe { binary_memory(cpu, op, addr as usize + i * usize::from(input.bytes)) };
    }
    VECTOR_PREFIX.record(run.len() as u64);
    ops.len()
}
