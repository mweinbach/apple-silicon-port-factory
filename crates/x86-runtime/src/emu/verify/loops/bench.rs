//! Time unmodified, position-independent self-loops extracted from a local PE.
//! Only fragments independently proven to exit after TRIPS on sandbox input
//! can be measured. Sampling is deterministic within families. No source
//! code, register contents, memory dumps or executable bytes are written.

use super::*;
use crate::emu::{fast::loops, interp::test_loop_burst, jit_tests::arena_alloc};

const TRIPS: u32 = 256;
// A closed-form loop can finish in less than a host clock tick. Use
// the median of seven sums of nine timings. Resets and state comparisons
// stay outside the timer for every individual run, including zero ticks.
const GROUPS: usize = 7;
const PER_GROUP: usize = 9;
const SAMPLES: usize = GROUPS * PER_GROUP;
const MODES: [&str; 4] = ["fast", "loops", "jit", "aot"];

fn ns_per_trip(times: &[u64]) -> f64 {
    assert_eq!(times.len(), SAMPLES);
    let mut totals: [u64; GROUPS] =
        core::array::from_fn(|i| times[i * PER_GROUP..(i + 1) * PER_GROUP].iter().sum());
    totals.sort_unstable();
    let ns = totals[GROUPS / 2];
    assert!(ns > 0, "fragment timing below clock resolution");
    ns as f64 / (PER_GROUP as f64 * f64::from(TRIPS))
}

#[test]
fn sub_tick_timings_include_zeroes_and_resist_outliers() {
    let mut samples = [0u64; SAMPLES];
    for group in samples.chunks_exact_mut(PER_GROUP) {
        group[..3].copy_from_slice(&[41, 42, 42]);
    }
    samples[0] = 1_000_000;
    assert_eq!(
        ns_per_trip(&samples),
        125.0 / (PER_GROUP as f64 * f64::from(TRIPS))
    );
}

fn set_end(sb: &mut Sandbox, cpu: &mut Cpu, ins: &Instruction, value: u64) -> Option<()> {
    match ins.op1_kind() {
        OpKind::Register => cpu.set_reg(ins.op1_register(), value),
        OpKind::Memory => {
            let addr = eff_addr_at_next_ip(cpu, ins);
            let bytes = ins.memory_size().size();
            if !sb.contains(addr, bytes as u64) || !(1..=8).contains(&bytes) {
                return None;
            }
            let start = (addr - sb.base) as usize;
            sb.snapshot[start..start + bytes].copy_from_slice(&value.to_le_bytes()[..bytes]);
        }
        _ => return None,
    }
    Some(())
}

fn prepare(sb: &mut Sandbox, code: &[Instruction], rva: u32, family: &str) -> Option<Cpu> {
    let mut init = seed(sb, code, rva, 3);
    let [body @ .., test, branch] = code else {
        return None;
    };
    if family == "nodes" {
        seed_nodes(sb, code, &mut init, TRIPS, 3)?;
        return Some(init);
    }
    if family == "probe" {
        seed_probe(sb, code, &mut init, TRIPS, 3)?;
        return Some(init);
    }
    if family == "chase" {
        // Lay out a chain of TRIPS distinct unaligned link fields. Recover
        // the invariant address term from the decoded operand, including
        // an optional second base or index. No PE pointers are followed.
        let load = body.first()?;
        let reg = load.op0_register();
        init.set_reg(reg, 0);
        let displacement = eff_addr_at_next_ip(&init, load);
        let first = 0x2003;
        let stride = 64;
        let link = |i: u64| (sb.base + first + i * stride).wrapping_sub(displacement);
        init.set_reg(reg, link(0));
        for i in 0..u64::from(TRIPS) {
            let start = (first + stride * i) as usize;
            let next = if i + 1 == u64::from(TRIPS) {
                0
            } else {
                link(i + 1)
            };
            sb.snapshot
                .get_mut(start..start + 8)?
                .copy_from_slice(&next.to_le_bytes());
        }
    }
    if family == "scan" {
        let mut cursor = init.clone();
        let post = test.mnemonic() == Mnemonic::Lea;
        let (inc, test) = if post {
            (test, body.first()?)
        } else {
            (body.first()?, test)
        };
        let reg = inc.op0_register();
        let width = test.memory_size().size();
        if !(1..=8).contains(&width) {
            return None;
        }
        let equal = branch.condition_code() == ConditionCode::e;
        let rhs = unsafe { init.read_op(test, 1, width as u32 * 8) };
        for i in 1..=TRIPS {
            cursor.set_reg(
                reg,
                init.get_reg(reg)
                    .wrapping_add(u64::from(i - u32::from(post))),
            );
            let addr = eff_addr_at_next_ip(&cursor, test);
            if !sb.contains(addr, width as u64) {
                return None;
            }
            let start = (addr - sb.base) as usize;
            let value = if (i == TRIPS) == equal { rhs ^ 1 } else { rhs };
            sb.snapshot[start..start + width].copy_from_slice(&value.to_le_bytes()[..width]);
        }
    } else if matches!(test.mnemonic(), Mnemonic::Add | Mnemonic::Sub)
        && test.op0_kind() == OpKind::Register
    {
        let count = test.op0_register();
        let (_, bits, _) = Cpu::reg_idx(count)?;
        if !matches!(bits, 32 | 64) || test.op1_kind() == OpKind::Memory {
            return None;
        }
        let value = unsafe { init.read_op(test, 1, bits) }.wrapping_mul(u64::from(TRIPS));
        init.set_reg(
            count,
            if test.mnemonic() == Mnemonic::Add {
                value.wrapping_neg()
            } else {
                value
            },
        );
    } else if test.mnemonic() == Mnemonic::Cmp && test.op0_kind() == OpKind::Register {
        // Either CMP operand may be the updated cursor. Only reverse a
        // register pair. Keep the original predicate for the exit check.
        let find_update = |r| {
            body.iter().find(|op| {
                op.op0_register() == r
                    && matches!(op.mnemonic(), Mnemonic::Inc | Mnemonic::Add | Mnemonic::Lea)
            })
        };
        let lhs = test.op0_register();
        let (r, update, reverse) = if let Some(update) = find_update(lhs) {
            (lhs, update, false)
        } else if test.op1_kind() == OpKind::Register {
            let rhs = test.op1_register();
            (rhs, find_update(rhs)?, true)
        } else {
            return None;
        };
        let delta = step_delta(&init, update)?;
        let span = delta.wrapping_mul(u64::from(TRIPS));
        if reverse {
            init.set_reg(lhs, init.get_reg(r).wrapping_add(span));
        } else if let Some(bound) = body.iter().find(|op| {
            family == "reduction"
                && test.op1_kind() == OpKind::Register
                && op.mnemonic() == Mnemonic::Lea
                && op.op0_register() == test.op1_register()
        }) {
            let end = eff_addr_at_next_ip(&init, bound);
            init.set_reg(r, end.wrapping_sub(span));
        } else {
            let end = init.get_reg(r).wrapping_add(span);
            set_end(sb, &mut init, test, end)?;
        }
    } else if family != "chase" || test.mnemonic() != Mnemonic::Test {
        return None;
    }
    if family == "indirect" {
        seed_indirect(sb, code, &init, TRIPS, 3)?;
    } else if family == "normalize" {
        seed_normalize(sb, code, &init, TRIPS, 3)?;
    }
    Some(init)
}

#[test]
fn prepare_seeds_both_orders_of_a_register_end_comparison() {
    let mut sb = Sandbox::new().unwrap();
    for modrm in [0xc8, 0xc1] {
        let code = [
            0x48, 0x83, 0xc0, 0x08, // add rax, 8
            0x48, 0x39, modrm, // cmp rax, rcx or cmp rcx, rax
            0x75, 0xf7, // jne start
        ];
        let insns: Vec<_> = Decoder::with_ip(64, &code, 0x1000, DecoderOptions::NONE)
            .into_iter()
            .collect();
        let cpu = prepare(&mut sb, &insns, 0x1000, "reduction").unwrap();
        assert_eq!(cpu.gpr[1], cpu.gpr[0] + u64::from(TRIPS) * 8);
    }
}

struct Bench {
    cache: JitCache,
    bc: Box<BlockCache>,
    sb: Sandbox,
    factory: iced_x86::InstructionInfoFactory,
}

impl Bench {
    fn measure(&mut self, pe: &MappedPe, code: &[Instruction], family: &str) -> Option<[f64; 4]> {
        let rva = (code[0].ip() - pe.base as u64) as u32;
        let mut init = prepare(&mut self.sb, code, rva, family)?;
        let total = TRIPS * code.len() as u32;
        let initial_ext = seed_avx512(u64::from(rva), 3);
        init.jx.zmm_hi_dirty = avx512::zmm_hi_dirty_mask(&initial_ext);
        avx512::avx512_restore(initial_ext);
        let mut reference = init.clone();
        unsafe { self.sb.load_snapshot() };
        for _ in 0..TRIPS {
            for ins in code {
                if reference.rip != ins.ip() {
                    return None;
                }
                let status = unsafe {
                    step_generic_one(&mut reference, ins, &self.sb, pe, &mut self.factory)
                };
                if !matches!(status, StepStatus::Ok) {
                    return None;
                }
            }
        }
        let end = code.last()?.next_ip();
        if reference.rip != end {
            return None;
        }
        let expected = unsafe { self.sb.capture() };
        let expected_ext = avx512::avx512_snapshot();
        // Relocate an exact copy into the test guest arena (ordinary RW
        // data). Neither adjacent PE code nor a PC-relative data dependency
        // may become part of this benchmark.
        let size = (end - code[0].ip()) as usize;
        let ptr = arena_alloc(1024, 64);
        assert!(size <= 15 * BLK_MAX_INSNS);
        unsafe {
            core::ptr::write_bytes(ptr, 0xcc, 1024);
            core::ptr::copy_nonoverlapping(code[0].ip() as *const u8, ptr, size);
        }
        let ip = ptr as u64;
        init.rip = ip;
        reference.rip = ip + size as u64;
        let bc = &mut *self.bc;
        let (off, len) = unsafe { BlockCache::get(bc, ip, &mut 0) }.ok()?;
        assert_eq!(len, code.len());
        let slot = BlockCache::slot(ip);
        let epoch = bc.sync_fast_gen(loops::MODE_BIT);
        bc.loops.clear();
        let id = bc.loops.prepare(&bc.ops[off..off + len], off as u32)?;
        assert_eq!(bc.loops.name(id), family);
        bc.index[slot].fast_gen = epoch;
        bc.index[slot].burst_data = id;
        // Use normal live translation so the taken edge can chain directly.
        let jit = (0..64).find_map(|_| unsafe { self.cache.lookup(ip, bc) })?;
        let mut batch = unsafe {
            VerifyAotBatch::build_for_text(&[ip], 1, &[(ptr as usize, ptr as usize + size)])
        }?;
        if batch.guest_count(ip) != Some(len) || unsafe { batch.apply_intra_links() }.0 == 0 {
            return None;
        }
        let (enter, aot) = batch.block_entry(ip)?;
        let mut times: [Vec<u64>; 4] = core::array::from_fn(|_| Vec::new());
        for round in 0..=SAMPLES {
            for k in 0..4 {
                let tier = (k + round) % 4;
                let mut cpu = init.clone();
                avx512::avx512_restore(initial_ext);
                unsafe { self.sb.load_snapshot() };
                bc.index[slot].burst_tag = if tier == 1 { loops::TAG } else { 0 };
                loops::EXECUTED.with(|c| c.set(0));
                let (steps, ns) = unsafe {
                    run_guarded(|| {
                        let start = Instant::now();
                        let n = match tier {
                            0 | 1 => test_loop_burst(&mut cpu, bc, slot, total) as i64,
                            2 => {
                                self.cache
                                    .run_code_for_verify(
                                        &mut cpu,
                                        bc,
                                        None,
                                        jit,
                                        i64::from(total) + 1,
                                    )
                                    .1
                            }
                            3 => {
                                self.cache
                                    .run_code_for_verify(
                                        &mut cpu,
                                        bc,
                                        Some(enter),
                                        aot,
                                        i64::from(total) + 1,
                                    )
                                    .1
                            }
                            _ => unreachable!(),
                        };
                        (n, start.elapsed().as_nanos() as u64)
                    })
                }
                .expect("fragment faulted after reference preflight");
                let name = MODES[tier];
                assert_eq!(
                    steps,
                    i64::from(total),
                    "{family}/{name} step count at {rva:x}"
                );
                assert_eq!(
                    loops::EXECUTED.with(|c| c.get()),
                    if tier == 1 { u64::from(total - 1) } else { 0 }
                );
                let mem = unsafe { self.sb.slice() };
                let diff = if tier < 2 {
                    compare_loop(&cpu, &reference, mem, &expected, Ok(steps as u32), total)
                } else {
                    // Translations track only Win64 ABI arguments and result.
                    // A full write is stored as 0 in the JIT and 64 in Cpu.
                    // Compare the value each engine exposes to the ABI.
                    for reg in [0, 1, 2, 8, 9] {
                        assert_eq!(
                            cpu.abi_gpr(reg),
                            reference.abi_gpr(reg),
                            "{family}/{name} {rva:x} ABI reg {reg}"
                        );
                    }
                    assert_eq!(cpu.df, reference.df);
                    compare_states(&cpu, &reference, mem, &expected, FALL, false, true)
                };
                let diff = match diff {
                    DiffResult::Match => {
                        compare_avx512_states(&avx512::avx512_snapshot(), &expected_ext)
                    }
                    other => other,
                };
                match diff {
                    DiffResult::Match => (),
                    DiffResult::Critical(kind, detail) => {
                        panic!("{family}/{name} {rva:x} {kind} {detail}")
                    }
                    DiffResult::NanPayloadOnly => {
                        panic!("{family}/{name} {rva:x} changed NaN payload")
                    }
                }
                if round != 0 {
                    times[tier].push(ns);
                }
            }
        }
        Some(times.map(|v| ns_per_trip(&v)))
    }
}

#[test]
#[ignore = "set PORT_INTERP_BENCH_PE to an owned local executable, use --release"]
fn bench_pe_loops() {
    assert!(!cfg!(debug_assertions), "use an optimized test binary");
    // The normal cfg(test) vector helper reads the environment on every
    // access. Pin the same enabled policy in every tier before starting.
    use crate::emu::mem::TEST_TSO_VEC;
    let old_tso_vec = TEST_TSO_VEC.with(|v| v.replace(Some(true)));
    let old_ext = avx512::avx512_snapshot();
    let source = std::env::var_os("PORT_INTERP_BENCH_PE").expect("provide PORT_INTERP_BENCH_PE");
    let pe = MappedPe::load(Path::new(&source)).unwrap();
    let (_, ips) = unsafe { aot::discover_blocks_for_verify(pe.base, pe.size, 0, 128, 4) };
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    let mut plans = Plans::default();
    let mut insns = Vec::new();
    for ip in ips {
        if !decode_loop(&pe, ip, &mut insns, BLK_MAX_INSNS)
            || insns.iter().any(|i| {
                is_forbidden_ins(i) || i.is_ip_rel_memory_operand() || i.has_segment_prefix()
            })
        {
            continue;
        }
        let mut ops: Vec<_> = insns.iter().map(fast::lower).collect();
        fast::fuse(&mut ops);
        plans.clear();
        let Some(id) = plans.prepare(&ops, 0) else {
            continue;
        };
        let family = plans.name(id);
        if matches!(family, "advance" | "poll") {
            continue;
        }
        groups.entry(family).or_default().push(ip);
    }
    jit::force(1);
    jit::test_set_knobs(jit::TestKnobs {
        aot_opt: Some(true),
        backend: Some(13),
        last_bits: Some(true),
        budget_be: Some(true),
        budget_light: Some(false),
        ..jit::TestKnobs::NONE
    });
    let mut bench = Bench {
        cache: JitCache::new(),
        bc: Box::new(BlockCache::new()),
        sb: Sandbox::new().unwrap(),
        factory: iced_x86::InstructionInfoFactory::new(),
    };
    unsafe { bench.cache.warm() };
    let mut total = 0;
    for (family, mut ips) in groups {
        ips.sort_unstable_by_key(|ip| (ip - pe.base as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let (mut accepted, mut tried) = (0, 0);
        for &ip in ips.iter().take(256) {
            assert!(decode_loop(&pe, ip, &mut insns, BLK_MAX_INSNS));
            tried += 1;
            if let Some([fast, loops, jit, aot]) = bench.measure(&pe, &insns, family) {
                let rva = ip - pe.base as u64;
                println!("fragment family={family} rva={rva:x} length={} trips={TRIPS} fast={fast:.4} loops={loops:.4} jit={jit:.4} aot={aot:.4}",insns.len());
                accepted += 1;
                total += 1;
                if accepted == 24 {
                    break;
                }
            }
        }
        println!(
            "sampling family={family} candidates={} tried={tried} timed={accepted}",
            ips.len()
        );
    }
    avx512::avx512_restore(old_ext);
    TEST_TSO_VEC.with(|v| v.set(old_tso_vec));
    jit::test_set_knobs(jit::TestKnobs::NONE);
    jit::force(0);
    assert!(total > 0, "no verified timing samples");
}
