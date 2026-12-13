//! Differential coverage for repeated atomic operations. The unoptimized
//! batch and the optimized batch share guest addresses and initial bytes.

use super::*;

const DMB: u32 = 0xd503_3bbf;

fn counted(wide: bool, f: impl FnOnce(&mut CodeAssembler)) -> u64 {
    let mut a = CodeAssembler::new(64).unwrap();
    let mut top = a.create_label();
    a.set_label(&mut top).unwrap();
    f(&mut a);
    if wide {
        a.add(r9, -1).unwrap();
    } else {
        a.sub(r9d, 1).unwrap();
    }
    a.jne(top).unwrap();
    program(a)
}

fn compile(ip: u64, enabled: bool) -> aot::VerifyAotBatch {
    compile_range(ip, enabled, None)
}

fn compile_range(ip: u64, enabled: bool, ram: Option<(usize, usize)>) -> aot::VerifyAotBatch {
    let _reset = signed_policy();
    test_set_knobs(TestKnobs {
        aot_opt: Some(enabled),
        last_bits: Some(true),
        ..test_knobs()
    });
    // SAFETY: the arena owns guest bytes throughout the test.
    let mut batch = unsafe { aot::VerifyAotBatch::build_for_ranges(&[ip], 1, &[], ram) }.unwrap();
    unsafe { batch.apply_intra_links() };
    batch
}

fn compare(ip: u64, batch: &aot::VerifyAotBatch, slots: i64, data: &mut [u8; 80]) {
    let baseline = compile(ip, false);
    let mut cache = JitCache::new();
    let mut blocks = Box::new(BlockCache::new());
    let start = data.as_mut_ptr() as u64;
    let mut input = Cpu::new_zeroed();
    input.rip = ip;
    input.jx.lb_on = 1;
    input.last_bits.fill(16);
    input.gpr[0] = u64::MAX - 37;
    input.gpr[2] = 0x80ff_0000_0000_1234;
    input.cf = true;
    for offset in 0..16 {
        input.gpr[1] = start.next_multiple_of(16) + offset;
        let pos = (input.gpr[1] - start) as usize;
        for count in [0, 1, 31, 32, 33, 34, 67, 0x1_0000_0021, u64::MAX] {
            input.gpr[9] = count;
            for value in [123, input.gpr[0], input.gpr[0].wrapping_add(count)] {
                let mut initial = [0x5cu8; 80];
                initial[pos..pos + 8].copy_from_slice(&value.to_le_bytes());
                for budget in [
                    1,
                    slots,
                    slots * 33 - 1,
                    slots * 33,
                    slots * 33 + 1,
                    slots * 80,
                ] {
                    let mut run = |which: &aot::VerifyAotBatch| {
                        data.copy_from_slice(&initial);
                        let (enter, code) = which.block_entry(ip).unwrap();
                        let mut cpu = input.clone();
                        // SAFETY: the address is valid for the entire memory access,
                        // including the tests that cross a 16-byte granule.
                        let exit = unsafe {
                            cache.run_code_for_verify(
                                &mut cpu,
                                &mut *blocks,
                                Some(enter),
                                code,
                                budget,
                            )
                        };
                        (
                            exit,
                            cpu.rip,
                            cpu.gpr,
                            cpu.rflags(),
                            cpu.pfv,
                            cpu.last_bits,
                            *data,
                        )
                    };
                    assert_eq!(
                        run(batch),
                        run(&baseline),
                        "offset={offset} count={count} value={value:x} budget={budget}"
                    );
                }
            }
        }
    }
}

#[test]
fn ordered_cmpxchg_runs_keep_failed_comparisons_and_partial_exits() {
    for wide in [false, true] {
        let ip = counted(wide, |a| {
            a.lea(rdx, qword_ptr(rax + r9)).unwrap();
            a.lock().cmpxchg(qword_ptr(rcx), rdx).unwrap();
            a.mov(rax, rdx).unwrap();
        });
        let batch = compile(ip, true);
        let hot = batch.hot_words(ip);
        let pos = hot
            .iter()
            .position(|&w| w & 0xffe0_fc00 == 0xc8a0_fc00)
            .unwrap();
        assert_eq!(hot[pos - 2], DMB);
        assert_eq!(hot[pos + 1], DMB);
        assert!(hot.iter().any(|&w| w & 0xffe0_fc00 == 0xc8e0_fc00));
        compare(ip, &batch, 5, &mut [0; 80]);
    }
}

#[test]
fn ordered_cmpxchg_runs_reject_changing_addresses_and_live_results() {
    for alias in [false, true] {
        let ip = counted(false, |a| {
            a.lea(rdx, qword_ptr(rax + r9)).unwrap();
            a.lock()
                .cmpxchg(qword_ptr(if alias { rax } else { rcx }), rdx)
                .unwrap();
            if alias {
                a.mov(rax, rdx).unwrap();
            } else {
                a.mov(r8, rax).unwrap();
            }
        });
        let batch = compile(ip, true);
        assert!(!batch
            .hot_words(ip)
            .iter()
            .any(|&w| w & 0xffe0_fc00 == 0xc8a0_fc00));
    }
}

fn locked_sum(xadd: bool, wide: bool) -> u64 {
    counted(wide, |a| {
        if xadd {
            a.mov(rdx, r9).unwrap();
            a.lock().xadd(qword_ptr(rcx), rdx).unwrap();
        } else {
            a.lock().add(qword_ptr(rcx), r9).unwrap();
        }
    })
}

#[test]
fn locked_sums_require_private_ram_and_preserve_old_values() {
    for xadd in [false, true] {
        for wide in [false, true] {
            let ip = locked_sum(xadd, wide);
            let mut data = [0u8; 80];
            let start = (data.as_mut_ptr() as usize).next_multiple_of(16);
            let predicts = |b: &aot::VerifyAotBatch| {
                b.hot_words(ip)
                    .iter()
                    .any(|&w| w & 0xffe0_fc00 == 0xc8a0_fc00)
            };
            assert!(!predicts(&compile(ip, true)));
            assert!(!predicts(&compile_range(
                ip,
                true,
                Some((start, start + 7))
            )));
            for bounds in [
                (start, start + 8),
                (start + 8, start + 16),
                (start, start + 32),
            ] {
                let batch = compile_range(ip, true, Some(bounds));
                assert!(predicts(&batch));
                compare(ip, &batch, if xadd { 4 } else { 3 }, &mut data);
            }
        }
    }
}

#[test]
fn locked_sums_recover_from_intervening_writes_without_losing_an_add() {
    use std::sync::{
        atomic::{AtomicU64, Ordering},
        Barrier,
    };
    const TRIPS: u64 = 131_071;
    for xadd in [false, true] {
        let ip = locked_sum(xadd, false);
        let value = AtomicU64::new(0);
        let addr = value.as_ptr() as usize;
        let batch = compile_range(ip, true, Some((addr, addr + 8)));
        let (enter, code) = batch.block_entry(ip).unwrap();
        let mut blocks = Box::new(BlockCache::new());
        let mut cache = JitCache::new();
        for seed in [0, 0xffff_ffff_ff00_0000] {
            let mut cpu = Cpu::new_zeroed();
            cpu.gpr[1] = addr as u64;
            cpu.gpr[9] = TRIPS;
            cpu.rip = ip;
            let barrier = Barrier::new(3);
            value.store(seed, Ordering::SeqCst);
            std::thread::scope(|s| {
                for _ in 0..2 {
                    s.spawn(|| {
                        barrier.wait();
                        for _ in 0..TRIPS {
                            value.fetch_add(5, Ordering::SeqCst);
                        }
                    });
                }
                barrier.wait();
                // SAFETY: all threads access one live, aligned atomic word.
                let budget = TRIPS as i64 * if xadd { 4 } else { 3 };
                let (_, used) = unsafe {
                    cache.run_code_for_verify(&mut cpu, &mut *blocks, Some(enter), code, budget)
                };
                assert_eq!(used, budget);
            });
            assert_eq!(cpu.gpr[9], 0);
            let expected = seed.wrapping_add(TRIPS * (TRIPS + 1) / 2 + 10 * TRIPS);
            assert_eq!(value.load(Ordering::SeqCst), expected);
        }
    }
}
