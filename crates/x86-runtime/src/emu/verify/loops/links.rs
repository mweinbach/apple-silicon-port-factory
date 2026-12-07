//! Differentially exercise direct transfers between real decoded prefixes.
//! The generic interpreter chooses and bounds-checks the entire path first.
//! Give only the two approved entries a current stamp. A wrong branch cannot
//! start executing an unchecked arm, even after millions of earlier trials.

use super::*;
use crate::emu::{
    block_cache::{BlkEntry, BlockCache},
    fast::loops::scalar,
};

const TRIALS: usize = 4;

fn prepare(cache: &mut BlockCache, code: &[Instruction], off: usize) -> Option<BlkEntry> {
    if code.len() < 2 {
        return None;
    }
    let ops = &mut cache.ops[off..off + code.len()];
    for (op, ins) in ops.iter_mut().zip(code) {
        *op = fast::lower(ins);
    }
    fast::fuse(ops);
    let (tag, data) = scalar::prepare(&cache.ops, &mut cache.arm_tokens, off, code.len())?;
    let mut entry = BlkEntry {
        ip: code[0].ip(),
        off: off as u32,
        len: code.len() as u8,
        burst_tag: tag,
        burst_data: data,
        ..BlkEntry::default()
    };
    scalar::prepare_edges(&mut entry, &cache.ops[off + code.len() - 1]);
    Some(entry)
}

#[derive(Default)]
struct Counts {
    heads: u64,
    table: u64,
    rust: u64,
    guard: u64,
    partial: u64,
    refused: u64,
    unsafe_mem: u64,
    unsupported: u64,
}

#[test]
#[ignore = "set PORT_INTERP_BENCH_PE to a local PE"]
fn verify_pe_links() {
    let source = std::env::var_os("PORT_INTERP_BENCH_PE").expect("provide PORT_INTERP_BENCH_PE");
    let pe = MappedPe::load(Path::new(&source)).unwrap();
    let (_, ips) = unsafe { aot::discover_blocks_for_verify(pe.base, pe.size, 0, 128, 4) };
    let mut sb = Sandbox::new().unwrap();
    let mut factory = iced_x86::InstructionInfoFactory::new();
    let mut cache = Box::new(BlockCache::new());
    let mut first = Vec::with_capacity(BLK_MAX_INSNS);
    let mut second = Vec::with_capacity(BLK_MAX_INSNS);
    let mut epoch = 0u32;
    let mut stats = Counts::default();

    for ip in ips {
        let _ = decode_loop(&pe, ip, &mut first, BLK_MAX_INSNS);
        let Some(last) = first.last() else { continue };
        // A self edge could otherwise send an incorrect condition back
        // into a second iteration whose memory has not been validated.
        if !matches!(
            last.flow_control(),
            FlowControl::ConditionalBranch | FlowControl::UnconditionalBranch | FlowControl::Call
        ) || last.near_branch_target() == ip
        {
            continue;
        }
        let Some(mut entry) = prepare(&mut cache, &first, 0) else {
            continue;
        };
        let n = scalar::count(entry.burst_tag);
        if n + 1 != first.len()
            || !matches!(cache.ops[n].kind, fast::K_JCC | fast::K_JMP | fast::K_CALL)
        {
            continue;
        }
        let start = BlockCache::slot(ip);
        let rva = (ip - pe.base as u64) as u32;
        stats.heads += 1;

        for trial in 0..TRIALS {
            let mut init = seed(&mut sb, &first, rva, trial);
            init.jx.lb_on = 0;
            let mut reference = init.clone();
            unsafe { sb.load_snapshot() };
            let mut checked = |ins: &Instruction, cpu: &mut Cpu| {
                match unsafe { step_generic_one(cpu, ins, &sb, &pe, &mut factory) } {
                    StepStatus::Ok => return true,
                    StepStatus::UnsafeMem => stats.unsafe_mem += 1,
                    StepStatus::Unhandled(_) => stats.unsupported += 1,
                }
                false
            };
            if !first.iter().all(|ins| checked(ins, &mut reference)) {
                continue;
            }
            let target = reference.rip;
            let next = BlockCache::slot(target);
            if next == start {
                stats.refused += 1;
                continue;
            }
            let _ = decode_loop(&pe, target, &mut second, BLK_MAX_INSNS);
            let Some(mut successor) = prepare(&mut cache, &second, BLK_MAX_INSNS) else {
                stats.refused += 1;
                continue;
            };
            let k = scalar::count(successor.burst_tag);
            let extra = usize::from(successor.burst_tag & scalar::KILLED != 0);
            if !second[..k + extra]
                .iter()
                .all(|ins| checked(ins, &mut reference))
            {
                continue;
            }
            let expected = unsafe { sb.capture() };
            // Generic set_reg always records widths. Disabled tracking
            // requires the candidate to leave every original byte intact.
            reference.last_bits = init.last_bits;
            unsafe { sb.load_snapshot() };
            let mut got = init.clone();
            epoch = epoch.checked_add(1).expect("link trial stamp exhausted");
            entry.fast_gen = epoch;
            successor.fast_gen = epoch;
            cache.index[start] = entry;
            cache.index[next] = successor;
            cache.fast_gen = epoch;
            cache.scalar_edges.publish(entry.burst_tag);
            // Exactly one transfer fits. Leave the same extra instruction
            // the real burst reserves for the outer dispatcher.
            let budget = (first.len() + k + 1) as u32;
            let progress = unsafe {
                run_guarded(|| scalar::run_chain(&mut got, &cache, start, epoch, budget))
            }
            .unwrap_or_else(|e| panic!("link {rva:x} trial {trial} fault {e:?}"));
            if progress.table_chains == 1 {
                // Replay the exact approved path with its slot hints
                // removed. A cold ARM transfer would now have to stop.
                // The warmed proof still has to match the cold run's
                // charge, partial progress, CPU state and memory image.
                let cold = unsafe { sb.capture() };
                unsafe { sb.load_snapshot() };
                cache.index[start].taken_slot = 0;
                cache.index[start].fall_slot = 0;
                let mut replay = init;
                let warm = unsafe {
                    run_guarded(|| scalar::run_chain(&mut replay, &cache, start, epoch, budget))
                }
                .unwrap_or_else(|e| panic!("warm link {rva:x} trial {trial} fault {e:?}"));
                assert_eq!(
                    (
                        warm.table_chains,
                        warm.chains,
                        warm.slot,
                        warm.done,
                        warm.steps
                    ),
                    (
                        1,
                        progress.chains,
                        progress.slot,
                        progress.done,
                        progress.steps
                    ),
                    "warm link {rva:x} trial {trial} lost or changed the transfer"
                );
                assert_eq!(replay.rip, got.rip, "warm link {rva:x} trial {trial} RIP");
                match compare_interpreter_state(&replay, &got, unsafe { sb.slice() }, &cold) {
                    DiffResult::Match => {}
                    DiffResult::Critical(kind, info) => {
                        panic!("warm link {rva:x} trial {trial} {kind} {info}")
                    }
                    DiffResult::NanPayloadOnly => {
                        panic!("warm link {rva:x} trial {trial} bit mismatch")
                    }
                }
                got = replay;
            }
            let done = if progress.chains == 0 {
                assert!(
                    progress.done < n
                        && progress.slot == start
                        && progress.steps == progress.done as u32,
                    "link {rva:x} trial {trial} lost transfer"
                );
                // The first aligned-access guard refused the prefix. Finish
                // from the actual cut without repeating prior accesses.
                unsafe {
                    run_guarded(|| {
                        run_fast_ops(&mut got, &cache.ops[progress.done..first.len()], None)
                    })
                }
                .unwrap_or_else(|e| panic!("link {rva:x} trial {trial} guard fault {e:?}"));
                stats.guard += 1;
                0
            } else {
                assert!(
                    progress.chains == 1
                        && progress.slot == next
                        && progress.done <= k
                        && progress.steps as usize == first.len() + progress.done,
                    "link {rva:x} trial {trial} wrong successor or charge"
                );
                assert_eq!(
                    progress.table_chains,
                    u32::from(cache.arm_tokens[n] != 0),
                    "link {rva:x} trial {trial} unexpected handler"
                );
                match progress.table_chains {
                    0 => stats.rust += 1,
                    1 => stats.table += 1,
                    _ => panic!("link {rva:x} trial {trial} extra transfer"),
                }
                stats.partial += u64::from(progress.done < k);
                progress.done
            };
            assert_eq!(got.rip, target, "link {rva:x} trial {trial} successor");
            let ops = &cache.ops[BLK_MAX_INSNS..];
            got.rip = ops[done].ip;
            unsafe { run_guarded(|| run_fast_ops(&mut got, &ops[done..k + extra], None)) }
                .unwrap_or_else(|e| panic!("link {rva:x} trial {trial} suffix fault {e:?}"));
            match compare_interpreter_state(&got, &reference, unsafe { sb.slice() }, &expected) {
                DiffResult::Match => {}
                DiffResult::Critical(kind, info) => {
                    panic!("link {rva:x} trial {trial} {kind} {info}")
                }
                DiffResult::NanPayloadOnly => panic!("link {rva:x} trial {trial} bit mismatch"),
            }
        }
    }
    let Counts {
        heads,
        table,
        rust,
        guard,
        partial,
        refused,
        unsafe_mem,
        unsupported,
    } = stats;
    assert_eq!(
        heads * TRIALS as u64,
        table + rust + guard + refused + unsafe_mem + unsupported
    );
    assert!(partial <= table + rust);
    println!("links heads={heads} table={table} rust={rust} guard={guard} partial={partial} refused={refused} unsafe_mem={unsafe_mem} unsupported={unsupported}");
}
