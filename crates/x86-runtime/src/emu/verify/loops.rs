//! Exercise the actual interpreter plans on discovered guest code. Each
//! reference trip must pass the generic verifier's memory checks before
//! running the candidate on the same bytes. No JIT cache is constructed.

use super::*;
use crate::emu::{avx512, fast::loops::Plans, BLK_MAX_INSNS};

/// Decode a straight-line loop within its mapped section. The verifier
/// admits up to three blocks. The timing harness also needs a single linked JIT
/// and AOT block, so it supplies the normal decoder limit.
fn decode_loop(pe: &MappedPe, ip: u64, insns: &mut Vec<Instruction>, max: usize) -> bool {
    insns.clear();
    let Some(&(_, end)) = pe.readable.iter().find(|&&(lo, hi)| lo <= ip && ip < hi) else {
        return false;
    };
    let size = (end - ip).min((15 * max) as u64);
    if ip < pe.base as u64 || ip + size > (pe.base + pe.size) as u64 {
        return false;
    }
    let bytes = unsafe { core::slice::from_raw_parts(ip as *const u8, size as usize) };
    for ins in Decoder::with_ip(64, bytes, ip, DecoderOptions::NONE)
        .into_iter()
        .take(max)
    {
        if ins.is_invalid() {
            break;
        }
        insns.push(ins);
        if ins.flow_control() != FlowControl::Next {
            return ins.flow_control() == FlowControl::ConditionalBranch
                && ins.near_branch_target() == ip;
        }
    }
    false
}

fn seed(sb: &mut Sandbox, insns: &[Instruction], rva: u32, trial: usize) -> Cpu {
    // Seed from a stable RVA; host mapping addresses change between processes.
    let mut cpu = seed_trial(sb, u64::from(rva), trial);
    cpu.rip = insns[0].ip();
    cpu.jx.lb_on = 1;
    cpu.last_bits = core::array::from_fn(|i| [8, 16, 64][(i + trial) % 3]);
    cpu.jx.ymm_dirty = (0..16).fold(0, |m, i| m | (u16::from(cpu.ymm_hi[i] != 0) << i));
    // Standard trials initialize every GPR as a sandbox pointer. Give
    // [base + index*scale] a small offset instead of adding two pointers.
    // Preserve a register that also occurs as a standalone base when possible.
    // Compilers also copy a post-increment index to a temporary and
    // scale that temporary before storing through [temporary + pointer].
    // Seed the incoming index, leaving the invariant pointer intact even
    // if the assembler placed it in the SIB index rather than base field.
    let post_index = match insns {
        [copy, inc, ..]
            if copy.mnemonic() == Mnemonic::Mov
                && copy.op0_kind() == OpKind::Register
                && copy.op1_kind() == OpKind::Register
                && inc.mnemonic() == Mnemonic::Inc
                && inc.op0_register() == copy.op1_register() =>
        {
            Cpu::reg_idx(copy.op1_register()).map(|(reg, _, _)| reg)
        }
        _ => None,
    };
    let offset = [0, 1, 3, 7][trial % 4];
    if let Some(reg) = post_index {
        cpu.gpr[reg] = offset;
    }
    let memory = || {
        insns.iter().filter(|ins| {
            ins.mnemonic() != Mnemonic::Lea
                && (0..ins.op_count()).any(|i| ins.op_kind(i) == OpKind::Memory)
        })
    };
    for ins in memory() {
        let (base, index) = (ins.memory_base(), ins.memory_index());
        if index == Register::None || base == Register::None || base == index {
            continue;
        }
        if post_index.is_some() && ins.op0_kind() == OpKind::Memory {
            continue;
        }
        let keep_index = ins.memory_index_scale() == 1
            && memory().any(|i| i.memory_base() == index && i.memory_index() == Register::None);
        if let Some((reg, _, _)) = Cpu::reg_idx(if keep_index { base } else { index }) {
            cpu.gpr[reg] = offset;
        }
    }
    if trial % 4 == 3 {
        // Exercise longer zero-terminated scans in addition to early exits.
        for b in &mut sb.snapshot {
            *b |= 1;
        }
    }
    // Give a linked-list traversal valid nodes to visit, including an
    // unaligned field. The generic interpreter still validates each load.
    let load = &insns[0];
    if load.mnemonic() == Mnemonic::Mov
        && load.op1_kind() == OpKind::Memory
        && load.memory_size().size() == 8
        && (load.op0_register() == load.memory_base() || load.op0_register() == load.memory_index())
    {
        let mut node = cpu.clone();
        for i in 0..34 {
            let addr = eff_addr_at_next_ip(&node, load);
            if !sb.contains(addr, 8) {
                break;
            }
            let next = if i == 32 && trial % 4 == 3 {
                0
            } else {
                sb.base + 0x9000 + i * 64
            };
            let start = (addr - sb.base) as usize;
            sb.snapshot[start..start + 8].copy_from_slice(&next.to_le_bytes());
            node.set_reg(load.op0_register(), next);
            if next == 0 {
                break;
            }
        }
    }
    cpu
}

// Decode the affine update used by the admitted counted loops. Never
// read guest memory while preparing trial inputs.
fn step_delta(init: &Cpu, step: &Instruction) -> Option<u64> {
    match step.mnemonic() {
        Mnemonic::Inc => Some(1),
        Mnemonic::Lea => Some(step.memory_displacement64()),
        Mnemonic::Add if !matches!(step.op1_kind(), OpKind::Memory | OpKind::Register) => {
            Some(unsafe { init.read_op(step, 1, 64) })
        }
        _ => None,
    }
}

// Random 32-bit keys usually put the first secondary load outside the
// sandbox. Seed repeated small keys at the actual record addresses. The
// generic interpreter checks all subsequent accesses, including any keys
// overwritten by a previous iteration.
fn seed_normalize(
    sb: &mut Sandbox,
    code: &[Instruction],
    init: &Cpu,
    trips: u32,
    trial: usize,
) -> Option<()> {
    let [load, .., step, _, _] = code else {
        return None;
    };
    let delta = step_delta(init, step)?;
    let reg = step.op0_register();
    let mut cursor = init.clone();
    for i in 0..trips {
        let slot = eff_addr_at_next_ip(&cursor, load);
        if !sb.contains(slot, 4) {
            return None;
        }
        let key = (i.wrapping_mul(5).wrapping_add(trial as u32)) % 13;
        let start = (slot - sb.base) as usize;
        sb.snapshot[start..start + 4].copy_from_slice(&key.to_le_bytes());
        cursor.set_reg(reg, cursor.get_reg(reg).wrapping_add(delta));
    }
    Some(())
}

// Populate pointer slots using the original addressing instructions.
// The generic interpreter still validates every effective store address,
// including any table entries overwritten by an earlier iteration.
fn seed_indirect(
    sb: &mut Sandbox,
    code: &[Instruction],
    init: &Cpu,
    trips: u32,
    skew: u64,
) -> Option<()> {
    let [load, body @ .., _, _] = code else {
        return None;
    };
    let mut cursor = init.clone();
    let update = body
        .iter()
        .position(|i| matches!(i.mnemonic(), Mnemonic::Inc | Mnemonic::Add | Mnemonic::Lea))?;
    let store = body.iter().position(|i| i.op0_kind() == OpKind::Memory)?;
    let step = &body[update];
    let reg = step.op0_register();
    let delta = step_delta(init, step)?;
    let mut prev = None;
    for i in 0..u64::from(trips) {
        let slot = eff_addr_at_next_ip(&cursor, load);
        if prev == Some(slot) {
            break;
        }
        if !sb.contains(slot, 8) {
            return None;
        }
        let next = cursor.get_reg(reg).wrapping_add(delta);
        cursor.set_reg(load.op0_register(), 0);
        if update < store {
            cursor.set_reg(reg, next);
        }
        let offset = eff_addr_at_next_ip(&cursor, &body[store]);
        let record = sb.base + 0x9000 + i * 64 + skew;
        let start = (slot - sb.base) as usize;
        sb.snapshot[start..start + 8].copy_from_slice(&record.wrapping_sub(offset).to_le_bytes());
        cursor.set_reg(reg, next);
        prev = Some(slot);
    }
    Some(())
}

// Lay out a chain entirely in the sandbox. Recover the incoming pointer
// from the x86 operands, independently of the optimized register mapping.
// Generic execution still preflights every read and decides the trip count.
fn seed_nodes(
    sb: &mut Sandbox,
    code: &[Instruction],
    init: &mut Cpu,
    trips: u32,
    skew: u64,
) -> Option<()> {
    let [body @ .., cmp, branch] = code else {
        return None;
    };
    let index = body
        .iter()
        .position(|ins| ins.op1_kind() == OpKind::Memory)?;
    let load = &body[index];
    let mut input = load.memory_base();
    for op in body[..index].iter().rev() {
        if op.op0_register() == input {
            input = op.op1_register();
        }
    }
    let bytes = cmp.memory_size().size();
    if !matches!(bytes, 1 | 2 | 4 | 8)
        || matches!(cmp.op1_kind(), OpKind::Register | OpKind::Memory)
    {
        return None;
    }
    let sentinel = unsafe { init.read_op(cmp, 1, (bytes * 8) as u32) };
    let base = sb.base + 0x2000 + skew;
    let ptr = |i: u32| base + u64::from(i) * 128;
    let mut put = |addr: u64, slice: &[u8]| {
        if !sb.contains(addr, slice.len() as u64) {
            return None;
        }
        let off = (addr - sb.base) as usize;
        sb.snapshot[off..off + slice.len()].copy_from_slice(slice);
        Some(())
    };
    for i in 0..trips {
        let link = ptr(i).wrapping_add(load.memory_displacement64());
        let next = ptr(i + 1);
        put(link, &next.to_le_bytes())?;
        let marker = next.wrapping_add(cmp.memory_displacement64());
        let flip = (i + 1 < trips) != (branch.mnemonic() == Mnemonic::Je);
        let value = sentinel ^ u64::from(flip);
        put(marker, &value.to_le_bytes()[..bytes])?;
    }
    init.set_reg(input, ptr(0));
    Some(())
}

// Place one stop marker at the requested triangular probe. Compute its
// location from the x86 increment rather than following the candidate.
fn seed_probe(
    sb: &mut Sandbox,
    code: &[Instruction],
    init: &mut Cpu,
    trips: u32,
    skew: usize,
) -> Option<()> {
    let [step, advance, and, vector, _, _, branch] = code else {
        return None;
    };
    let width = vector.memory_size().size();
    if !matches!(width, 16 | 32)
        || vector.memory_index_scale() != 1
        || and.op1_kind() != OpKind::Register
        || step.immediate(1) != width as u64
    {
        return None;
    }
    let index = advance.op0_register();
    let pointer = if vector.memory_base() == index {
        vector.memory_index()
    } else if vector.memory_index() == index {
        vector.memory_base()
    } else {
        return None;
    };
    Cpu::reg_idx(pointer)?;
    let hit = match vector.mnemonic() {
        Mnemonic::Vpcmpgtb | Mnemonic::Vpcmpeqb => {
            let i = Cpu::xmm_idx(vector.op1_register())?;
            init.xmm[i] = 0;
            init.clear_ymm_hi_reg_only(i);
            if vector.mnemonic() == Mnemonic::Vpcmpgtb {
                0x80
            } else {
                0
            }
        }
        _ => 0x80,
    };
    let span = width * 512;
    let start = 0x4000 + skew;
    let data = sb.snapshot.get_mut(start..start + span)?;
    let (miss, stop) = if branch.mnemonic() == Mnemonic::Je {
        (1, hit)
    } else {
        (hit, 1)
    };
    data.fill(miss);
    let end = (trips * (trips + 1) / 2) as usize * width % span;
    data[end..end + width].fill(stop);
    init.set_reg(
        pointer,
        (sb.base + start as u64).wrapping_sub(vector.memory_displacement64()),
    );
    init.set_reg(step.op0_register(), 0);
    init.set_reg(index, 0);
    init.set_reg(and.op1_register(), (span - 1) as u64);
    Some(())
}

fn compare_loop(
    got: &Cpu,
    want: &Cpu,
    mem_got: &[u8],
    mem_want: &[u8],
    actual: Result<u32, (i32, usize)>,
    expected: u32,
) -> DiffResult {
    let trips = match actual {
        Ok(n) => n,
        Err((sig, addr)) => {
            return DiffResult::Critical("fault", format!("signal={sig} addr={addr:#x}"))
        }
    };
    if trips != expected {
        return DiffResult::Critical("trips", format!("got={trips} want={expected}"));
    }
    compare_interpreter_state(got, want, mem_got, mem_want)
}

fn compare_interpreter_state(got: &Cpu, want: &Cpu, mem_got: &[u8], mem_want: &[u8]) -> DiffResult {
    if got.last_bits != want.last_bits {
        return DiffResult::Critical(
            "last_bits",
            format!("got={:?} want={:?}", got.last_bits, want.last_bits),
        );
    }
    if got.pfv != want.pfv || got.df != want.df || got.jx.ymm_dirty != want.jx.ymm_dirty {
        return DiffResult::Critical(
            "state",
            format!(
                "pfv/df/ymm_dirty got={:#x}/{}/{:#x} want={:#x}/{}/{:#x}",
                got.pfv, got.df, got.jx.ymm_dirty, want.pfv, want.df, want.jx.ymm_dirty,
            ),
        );
    }
    if got.jx.zmm_hi_dirty != want.jx.zmm_hi_dirty {
        return DiffResult::Critical(
            "zmm_hi_dirty",
            format!(
                "got={:#x} want={:#x}",
                got.jx.zmm_hi_dirty, want.jx.zmm_hi_dirty
            ),
        );
    }
    compare_states(got, want, mem_got, mem_want, FALL, false, true)
}

pub(super) fn verify(
    pe: &MappedPe,
    cfg: &VerifyConfig,
    ips: &[u64],
    sb: &mut Sandbox,
    rep: &mut BinaryVerifyReport,
) {
    let mut plans = Plans::default();
    let mut factory = iced_x86::InstructionInfoFactory::new();
    let mut insns = Vec::with_capacity(BLK_MAX_INSNS);
    let mut ops = Vec::with_capacity(BLK_MAX_INSNS);
    for &ip in ips {
        if !decode_loop(pe, ip, &mut insns, fast::loops::MAX_LOOP_INSNS)
            || cfg.fp_only
                && !insns
                    .iter()
                    .any(|ins| is_fp_or_simd_mnemonic(ins.mnemonic()))
        {
            continue;
        }
        rep.loops.heads += 1;
        let rva = ip.wrapping_sub(pe.base as u64) as u32;
        ops.clear();
        ops.extend(insns.iter().map(fast::lower));
        for block in ops.chunks_mut(BLK_MAX_INSNS) {
            fast::fuse(block);
        }
        plans.clear();
        let Some(id) = plans.prepare(&ops, 0) else {
            continue;
        };
        let name = plans.name(id);
        rep.loops.candidates += 1;
        *rep.loops.by_family.entry(name).or_default() += 1;
        let mut tested = false;
        'trial: for trial in 0..cfg.trials.max(1) {
            let limit = [1, 7, 17, 33][trial % 4];
            let mut init = seed(sb, &insns, rva, trial);
            if name == "nodes" {
                let length = [1, 4, 19, 33][trial % 4];
                let _ = seed_nodes(sb, &insns, &mut init, length, (trial % 4) as u64);
            } else if name == "probe" {
                let length = [1, 4, 19, 33][trial % 4];
                let _ = seed_probe(sb, &insns, &mut init, length, trial % 4);
            } else if name == "indirect" {
                let _ = seed_indirect(sb, &insns, &init, limit, (trial % 4) as u64);
            } else if name == "normalize" {
                let _ = seed_normalize(sb, &insns, &init, limit, trial);
            }
            // A VEX write must also clear corresponding upper ZMM bits. Seed
            // the separate thread-local register bank for both executions.
            let initial_ext = seed_avx512(u64::from(rva), trial);
            init.jx.zmm_hi_dirty = avx512::zmm_hi_dirty_mask(&initial_ext);
            avx512::avx512_restore(initial_ext);
            let mut reference = init.clone();
            unsafe { sb.load_snapshot() };
            let mut expected = 0;
            while expected < limit && reference.rip == ip {
                for ins in &insns {
                    // The shared verifier conservatively excludes PAUSE
                    // along with native system operations. This bounded,
                    // interpreter-only comparison can execute its real
                    // zero-operand generic handler. No native code or wait
                    // protocol runs, and every poll load is still checked.
                    let status = if ins.code() == iced_x86::Code::Pause && ins.op_count() == 0 {
                        reference.rip = ins.next_ip();
                        if unsafe { reference.exec_generic_ins(ins) } {
                            StepStatus::Ok
                        } else {
                            StepStatus::Unhandled(Mnemonic::Pause)
                        }
                    } else {
                        unsafe { step_generic_one(&mut reference, ins, sb, pe, &mut factory) }
                    };
                    match status {
                        StepStatus::Ok => {}
                        StepStatus::UnsafeMem => {
                            rep.trials_skipped_mem += 1;
                            continue 'trial;
                        }
                        StepStatus::Unhandled(mn) => {
                            *rep.unhandled_mnemonics
                                .entry(format!("{mn:?}"))
                                .or_default() += 1;
                            rep.trials_skipped_unsup += 1;
                            continue 'trial;
                        }
                    }
                }
                expected += 1;
            }
            let want_mem = unsafe { sb.capture() };
            let want_ext = avx512::avx512_snapshot();
            avx512::avx512_restore(initial_ext);
            unsafe { sb.load_snapshot() };
            let mut candidate = init.clone();
            let actual = unsafe {
                run_guarded(|| {
                    let trips =
                        plans.run(&mut candidate, id, 0, ops.len(), limit * ops.len() as u32);
                    if trips != 0 {
                        // The production burst owns the final Jcc as well.
                        run_fast_ops(&mut candidate, &ops[ops.len() - 1..], None);
                    }
                    trips
                })
            };
            if let Ok(n) = actual {
                if n == 0 {
                    rep.loops.declined += 1;
                    // Declining is legal only when no effects were committed.
                    reference = init;
                    expected = 0;
                } else {
                    tested = true;
                    rep.trials_executed += 1;
                    rep.loops.iterations += n as usize;
                    rep.loops.multi_trip_trials += usize::from(n > 1);
                    *rep.loops.trials_by_family.entry(name).or_default() += 1;
                }
            }
            let expected_mem = if expected == 0 {
                &sb.snapshot
            } else {
                &want_mem
            };
            let diff = compare_loop(
                &candidate,
                &reference,
                unsafe { sb.slice() },
                expected_mem,
                actual,
                expected,
            );
            let diff = match diff {
                DiffResult::Match => compare_avx512_states(
                    &avx512::avx512_snapshot(),
                    if expected == 0 {
                        &initial_ext
                    } else {
                        &want_ext
                    },
                ),
                other => other,
            };
            let (kind, detail) = match diff {
                DiffResult::Match => continue,
                DiffResult::Critical(k, d) => (k, d),
                DiffResult::NanPayloadOnly => ("nan", "unexpected NaN payload change".into()),
            };
            rep.loops.mismatches += 1;
            if rep.mismatches.len() < cfg.max_mismatches {
                rep.mismatches.push(MismatchRecord {
                    module: pe.name.clone(),
                    rva,
                    engine: "interp-loops",
                    trial,
                    kind,
                    detail,
                    disasm: format_block_disasm(&insns),
                });
            }
        }
        rep.blocks_tested += usize::from(tested);
    }
}

#[cfg(test)]
mod bench;
#[cfg(test)]
mod links;
#[cfg(test)]
mod prefixes;
