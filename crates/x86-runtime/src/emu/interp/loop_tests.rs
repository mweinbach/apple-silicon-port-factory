//! Exercise loop plans through the real burst, with both short and near Jcc.

use super::*;
use crate::emu::{fast::loops, jit_tests::arena_alloc};
use iced_x86::code_asm::*;

fn guest(assemble: impl FnOnce(&mut CodeAssembler)) -> u64 {
    let mut a = CodeAssembler::new(64).unwrap();
    assemble(&mut a);
    a.ret().unwrap();
    // A six-block stream can exceed 512 encoded bytes. Leave a full
    // decoder window after every possible final instruction boundary.
    const ALLOC: usize = 2048;
    let ptr = arena_alloc(ALLOC, 64);
    // The default block encoder may shorten an explicitly near backedge.
    let bytes = a
        .assemble_options(ptr as u64, iced_x86::BlockEncoderOptions::DONT_FIX_BRANCHES)
        .unwrap()
        .inner
        .code_buffer;
    assert!(bytes.len() + BLK_MAX_INSNS * 15 <= ALLOC);
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len()) };
    ptr as u64
}

fn compare_budgets(ip: u64, initial: &Cpu, max: u32, bytes: Option<&mut [u8]>) {
    compare_bursts(ip, initial, max, bytes, loops::TAG);
}

fn compare_bursts(ip: u64, initial: &Cpu, max: u32, mut bytes: Option<&mut [u8]>, tag: u8) {
    let mut bc = Box::new(BlockCache::new());
    let slot = BlockCache::slot(ip);
    let (off, len) = unsafe { BlockCache::get(&mut *bc, ip, &mut 0) }
        .ok()
        .unwrap();
    let epoch = bc.sync_fast_gen(loops::MODE_BIT);
    bc.index[slot].fast_gen = epoch;
    let ops = &bc.ops[off..off + len];
    let (tag, id, minimum) = match tag {
        loops::TAG => (tag, bc.loops.prepare(ops, off as u32).unwrap(), len as u32),
        loops::VECTOR_TAG => {
            let (tag, data) = loops::prefix::plan(ops).unwrap();
            (tag, data, loops::prefix::count(tag, data) as u32 + 1)
        }
        loops::scalar::FIRST => {
            let (tag, writes) =
                loops::scalar::prepare(&bc.ops, &mut bc.arm_tokens, off, len).unwrap();
            (tag, writes, loops::scalar::count(tag) as u32 + 1)
        }
        _ => unreachable!(),
    };
    let saved = bytes.as_deref().map(<[u8]>::to_vec);
    let mut run = |enabled, budget| {
        if let (Some(dst), Some(src)) = (bytes.as_deref_mut(), &saved) {
            dst.copy_from_slice(src);
        }
        bc.index[slot].burst_tag = if enabled { tag } else { 0 };
        bc.index[slot].burst_data = id;
        let mut cpu = initial.clone();
        cpu.rip = ip;
        TEST_INTERP_BURST_CHAINS.with(|c| c.set(0));
        let exit = unsafe { interp_burst(&mut cpu, &mut *bc, slot, off, len, epoch, budget) };
        assert!(
            (1..=budget).contains(&exit.steps),
            "charged {} steps against {budget}",
            exit.steps
        );
        let fx = match exit.fx {
            fast::Fx::JccNear(t) => Some(t),
            fast::Fx::Done => None,
            _ => panic!("unexpected loop exit"),
        };
        let resume = (exit.steps, exit.last_ip, exit.next_off, exit.next_left, fx);
        let state = (
            cpu.gpr,
            cpu.last_bits,
            cpu.rip,
            cpu.rflags(),
            cpu.pfv,
            cpu.xmm,
            cpu.ymm_hi,
            cpu.jx.ymm_dirty,
        );
        let chains = TEST_INTERP_BURST_CHAINS.with(|c| c.get());
        (state, resume, chains, bytes.as_deref().map(<[u8]>::to_vec))
    };
    for budget in 1..=max {
        loops::EXECUTED.with(|c| c.set(0));
        let original = run(false, budget);
        assert_eq!(run(true, budget), original, "budget={budget}");
        let used = loops::EXECUTED.with(|c| c.get());
        assert_eq!(used != 0, budget >= minimum, "budget={budget}");
    }
}

#[test]
fn fused_compare_stops_before_its_branch_at_the_last_available_step() {
    for near in [false, true] {
        let ip = guest(|a| {
            a.set_prefer_short_branch(!near);
            let mut top = a.create_label();
            a.set_label(&mut top).unwrap();
            a.cmp(rax, rdx).unwrap();
            a.jb(top).unwrap();
        });
        let mut bc = Box::new(BlockCache::new());
        let (off, len) = unsafe { BlockCache::get(&mut *bc, ip, &mut 0) }
            .ok()
            .unwrap();
        let slot = BlockCache::slot(ip);
        let epoch = bc.sync_fast_gen(loops::MODE_BIT);
        bc.index[slot].fast_gen = epoch;
        let branch = bc.ops[off + 1];
        assert_eq!(len, 2);
        assert_eq!(branch.len > 2, near);
        assert_eq!(bc.ops[off].kind, fast::K_CMPJ_RR);
        for taken in [false, true] {
            let mut initial = Cpu::new_zeroed();
            initial.gpr[2] = u64::from(taken);
            initial.rip = branch.ip;
            let mut reference = initial.clone();
            let start = bc.ops.as_ptr().wrapping_add(off);
            let (fx, steps, last) = unsafe { fast::run_chain(&mut reference, start, 1, 1) };
            assert_eq!((steps, last, reference.rip), (1, start, branch.ip));
            assert!(matches!(fx, fast::Fx::Done));
            assert_eq!(reference.cf, taken);
            let mut cpu = initial;
            cpu.rip = ip;
            let cut = unsafe { interp_burst(&mut cpu, &mut *bc, slot, off, len, epoch, 1) };
            assert!(matches!(cut.fx, fast::Fx::Done));
            assert_eq!(
                (cut.steps, cut.last_ip, cut.next_off, cut.next_left),
                (1, ip, off + 1, 1)
            );
            assert_eq!(
                (cpu.rip, cpu.rflags(), cpu.pfv),
                (branch.ip, reference.rflags(), reference.pfv)
            );
            cpu.rip = branch.ip + u64::from(branch.len);
            let (fx, steps, last) = unsafe { fast::run_chain(&mut cpu, start.add(1), 0, 1) };
            assert_eq!((steps, last), (1, start.wrapping_add(1)));
            if taken && near {
                assert!(matches!(fx, fast::Fx::JccNear(t) if t == ip));
            } else {
                assert!(matches!(fx, fast::Fx::Done));
                assert_eq!(
                    cpu.rip,
                    if taken {
                        ip
                    } else {
                        branch.ip + u64::from(branch.len)
                    }
                );
            }
        }
    }
}

#[test]
fn ordered_float_map_and_reduction_resume_through_every_partial_row() {
    for map in [false, true] {
        let ip = guest(|a| {
            let mut top = a.create_label();
            a.set_label(&mut top).unwrap();
            if map {
                a.vmovups(xmm5, xmmword_ptr(rcx)).unwrap();
                a.movups(xmm6, xmmword_ptr(rcx + 16)).unwrap();
                a.mulps(xmm5, xmm1).unwrap();
                a.vmulps(xmm6, xmm6, xmm1).unwrap();
                a.movups(xmmword_ptr(rcx + 3), xmm5).unwrap();
                a.movups(xmmword_ptr(rcx + 19), xmm6).unwrap();
            } else {
                a.vmovss(xmm2, dword_ptr(rcx)).unwrap();
                a.mulss(xmm2, xmm2).unwrap();
                a.vaddss(xmm0, xmm0, xmm2).unwrap();
            }
            a.add(rcx, 32).unwrap();
            a.sub(rdx, 1).unwrap();
            a.jne(top).unwrap();
        });
        let mut bytes: [u8; 448] = core::array::from_fn(|i| (i * 129 + i / 8) as u8);
        let mut cpu = Cpu::new_zeroed();
        cpu.gpr[1] = bytes.as_mut_ptr() as u64 + 1;
        cpu.gpr[2] = 11;
        cpu.xmm[0] = 0xbeef_f00d_aaa5_0000_3f80_0000;
        cpu.xmm[1] = 0xbf80_0001_7f81_23ab_0080_0000_3f01_2345;
        cpu.ymm_hi = [u128::MAX; 16];
        cpu.jx.ymm_dirty = u16::MAX;
        cpu.jx.lb_on = 1;
        compare_budgets(ip, &cpu, 112, Some(&mut bytes));
    }
}

#[test]
fn vector_horizontal_prefix_resumes_after_every_lane_and_final_move() {
    let ip = guest(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        a.vpmaxud(ymm0, ymm0, ymm1).unwrap();
        a.vpmaxud(ymm1, ymm2, ymm3).unwrap();
        a.vpmaxud(ymm0, ymm0, ymm1).unwrap();
        a.vextracti128(xmm1, ymm0, 1).unwrap();
        a.vpmaxud(xmm0, xmm0, xmm1).unwrap();
        a.vpshufd(xmm1, xmm0, 0xee).unwrap();
        a.vpmaxud(xmm0, xmm0, xmm1).unwrap();
        a.vpshufd(xmm1, xmm0, 0x55).unwrap();
        a.vpmaxud(xmm0, xmm0, xmm1).unwrap();
        a.vmovd(eax, xmm0).unwrap();
        a.vmovups(xmm6, xmmword_ptr(rdi)).unwrap();
        a.mov(r9, r8).unwrap();
        a.vzeroupper().unwrap();
        a.dec(ecx).unwrap();
        a.jne(top).unwrap();
    });
    let mut cpu = Cpu::new_zeroed();
    cpu.gpr[0] = u64::MAX;
    cpu.gpr[1] = 7;
    let mut data = [0x4du8; 17];
    cpu.gpr[7] = data.as_mut_ptr() as u64 + 1;
    cpu.xmm = core::array::from_fn(|i| (i as u128 + 9) << 66);
    cpu.ymm_hi = core::array::from_fn(|i| (i as u128 + 3) << 107);
    cpu.jx.ymm_dirty = u16::MAX;
    cpu.jx.lb_on = 1;
    cpu.cf = true;
    compare_bursts(ip, &cpu, 107, Some(&mut data), loops::VECTOR_TAG);
}

#[test]
fn horizontal_pair_and_two_frame_instructions_resume_at_every_cut() {
    let ip = guest(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        a.paddq(xmm11, xmm5).unwrap();
        a.pshufd(xmm5, xmm11, 0xee).unwrap();
        a.paddq(xmm11, xmm5).unwrap();
        a.movq(rax, xmm11).unwrap();
        a.pop(rbp).unwrap();
        a.vzeroupper().unwrap();
        a.jne(top).unwrap();
    });
    let mut frame = [0x35u8; 24];
    for skew in 0..8 {
        let mut cpu = Cpu::new_zeroed();
        cpu.gpr[4] = frame.as_mut_ptr() as u64 + skew;
        cpu.xmm = core::array::from_fn(|i| 0x9876_abcd_7fff_ffffu128.rotate_left(i as u32 * 9));
        cpu.ymm_hi = [u128::MAX; 16];
        cpu.jx.ymm_dirty = u16::MAX;
        cpu.zf = true;
        cpu.jx.lb_on = (skew & 1) as u8;
        compare_bursts(ip, &cpu, 9, Some(&mut frame), loops::VECTOR_TAG);
    }
}

#[test]
fn vector_register_prefix_preserves_flags_and_resumes_at_every_cut() {
    let ip = guest(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        a.movd(xmm0, eax).unwrap();
        a.pshufd(xmm1, xmm0, 0).unwrap();
        a.vpmaxud(ymm1, ymm6, ymm1).unwrap();
        a.vpshufd(ymm1, ymm1, 0x1b).unwrap();
        a.vpaddq(ymm6, ymm1, ymm6).unwrap();
        a.vextracti128(xmm3, ymm6, 1).unwrap();
        a.vinserti128(ymm6, ymm6, xmm1, 1).unwrap();
        a.vpxor(xmm3, xmm1, xmm3).unwrap();
        a.movd(eax, xmm3).unwrap();
        a.vmovq(xmm5, rdx).unwrap();
        a.movdqa(xmm8, xmm5).unwrap();
        a.movq(rdx, xmm6).unwrap();
        a.dec(ecx).unwrap();
        a.jne(top).unwrap();
    });
    let mut cpu = Cpu::new_zeroed();
    cpu.gpr[0] = 0xffff_0000_aa55_7001;
    cpu.gpr[1] = 9;
    cpu.gpr[2] = 0x80ff_fff0_1234_5678;
    cpu.xmm = core::array::from_fn(|i| u128::MAX - 0x10001 * i as u128);
    cpu.ymm_hi = core::array::from_fn(|i| (i as u128 + 1) << 94);
    cpu.jx.ymm_dirty = u16::MAX;
    cpu.jx.lb_on = 1;
    cpu.cf = true;
    compare_bursts(ip, &cpu, 130, None, loops::VECTOR_TAG);
}

#[test]
fn scalar_prefix_preserves_live_flags_and_overlapping_accesses_at_every_cut() {
    let ip = guest(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        a.movzx(eax, byte_ptr(rdi + r9)).unwrap();
        a.shl(eax, cl).unwrap();
        a.xor(eax, r10d).unwrap();
        a.mov(word_ptr(rdi + r9 + 1), ax).unwrap();
        a.movsx(edx, word_ptr(rdi + r9)).unwrap();
        a.not(edx).unwrap();
        a.add(r10d, edx).unwrap();
        a.shr(r10d, cl).unwrap();
        a.adc(r11d, r10d).unwrap();
        a.add(r9d, 1).unwrap();
        a.cmp(r9d, 8).unwrap();
        a.jne(top).unwrap();
    });
    let mut bytes = [0x96u8; 13];
    for count in [0, 1, 15, 31, 32, 63, 64, 255] {
        let mut cpu = Cpu::new_zeroed();
        cpu.gpr[1] = count;
        cpu.gpr[7] = bytes.as_mut_ptr() as u64 + 1;
        cpu.gpr[10] = 0x9876_5432_8abc_def0;
        cpu.jx.lb_on = 1;
        cpu.cf = true;
        compare_bursts(ip, &cpu, 99, Some(&mut bytes), loops::scalar::FIRST);
    }
}

#[test]
fn scalar_and_register_only_streams_never_reuse_the_other_modes_tokens() {
    let ip = guest(|a| {
        a.mov(eax, ecx).unwrap();
        a.add(eax, edx).unwrap();
        a.xor(eax, 51).unwrap();
        a.sub(eax, 4).unwrap();
        a.shl(eax, 3).unwrap();
        a.movzx(r10d, byte_ptr(r8)).unwrap();
        a.add(eax, r10d).unwrap();
    });
    let data = [24u8];
    jit::force(2);
    for (scalar, register) in [
        (true, false),
        (false, true),
        (false, false),
        (true, true),
        (false, true),
        (true, false),
    ] {
        fast::arm64::FORCE.with(|c| c.set(Some(register)));
        fast::arm64::EXECUTED.with(|c| c.set(0));
        loops::FORCE.with(|c| c.set(Some(scalar)));
        loops::EXECUTED.with(|c| c.set(0));
        let value = unsafe { emu_run(ip, [300, 9, data.as_ptr() as u64, 0, 0, 0, 0, 0]) };
        assert_eq!(value, (((309 ^ 51) - 4) << 3) + 24);
        assert_eq!(test_last_steps(), 8);
        // The scalar chain consumes the actual final RET. The register-only
        // path leaves RET and the memory access to the ordinary interpreter.
        assert_eq!(
            loops::EXECUTED.with(|c| c.get()),
            if scalar { 8 } else { 0 }
        );
        assert_eq!(
            fast::arm64::EXECUTED.with(|c| c.get()) > 0,
            register && !scalar
        );
    }
    fast::arm64::FORCE.with(|c| c.set(None));
    loops::FORCE.with(|c| c.set(None));
    jit::force(0);
}

#[test]
fn scan_budget_and_resume_match_at_every_cut() {
    for near in [true, false] {
        let ip = guest(|a| {
            a.set_prefer_short_branch(!near);
            let mut top = a.create_label();
            a.set_label(&mut top).unwrap();
            a.inc(rax).unwrap();
            a.cmp(byte_ptr(rcx + rax), 0).unwrap();
            a.jne(top).unwrap();
        });
        let bytes = unsafe { core::slice::from_raw_parts(ip as *const u8, 16) };
        let branch = iced_x86::Decoder::with_ip(64, bytes, ip, iced_x86::DecoderOptions::NONE)
            .into_iter()
            .nth(2)
            .unwrap();
        assert_eq!(branch.len(), if near { 6 } else { 2 });
        assert_eq!(branch.near_branch_target(), ip);
        let mut bytes = [0x80u8; 39];
        bytes[38] = 0;
        let mut cpu = Cpu::new_zeroed();
        cpu.gpr[0] = u64::MAX;
        cpu.gpr[1] = bytes.as_ptr() as u64;
        cpu.cf = true;
        cpu.df = true;
        cpu.jx.lb_on = 1;
        cpu.last_bits.fill(8);
        compare_budgets(ip, &cpu, 122, None);
    }
}

#[test]
fn warm_interpreter_readmits_evicted_heads_after_multiple_clock_sweeps() {
    // MOV RAX,-1 / INC RAX / CMP byte [RCX+RAX],0 / JNE head / RET.
    let bytes = [
        0x48, 0xc7, 0xc0, 0xff, 0xff, 0xff, 0xff, 0x48, 0xff, 0xc0, 0x80, 0x3c, 1, 0, 0x75, 0xf7,
        0xc3,
    ];
    let n = 2 * loops::MAX_PLANS + 1;
    let code = arena_alloc(n * 32, 64);
    for i in 0..n {
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), code.add(32 * i), bytes.len()) };
    }
    let mut data = [1u8; 257];
    data[256] = 0;
    jit::force(2);
    loops::FORCE.with(|c| c.set(Some(true)));
    for i in (0..n).chain([0, 1, n - 1, n / 2]) {
        loops::EXECUTED.with(|c| c.set(0));
        let ip = code as u64 + (32 * i) as u64;
        let result = unsafe { emu_run(ip, [data.as_ptr() as u64, 0, 0, 0, 0, 0, 0, 0]) };
        assert_eq!(result, 256);
        assert_eq!(test_last_steps(), 2 + 3 * 257);
        assert!(loops::EXECUTED.with(|c| c.get()) >= 3 * 256 - 1, "head {i}");
    }
    loops::FORCE.with(|c| c.set(None));
    jit::force(0);
}

#[test]
fn warm_interpreter_loop_invalidated_by_mode_and_hook_changes() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "win64" fn hook() -> u64 {
        CALLS.fetch_add(1, Ordering::Relaxed);
        9001
    }
    let ip = guest(|a| {
        a.mov(rax, -1i64).unwrap();
        let mut top = a.create_label();
        a.call(top).unwrap();
        a.ret().unwrap();
        a.set_label(&mut top).unwrap();
        a.inc(rax).unwrap();
        a.cmp(byte_ptr(rcx + rax), 0).unwrap();
        a.jne(top).unwrap();
    });
    let mut bytes = vec![0x80u8; 12289];
    bytes[12288] = 0;
    let call = |enabled| {
        loops::FORCE.with(|c| c.set(Some(enabled)));
        loops::EXECUTED.with(|c| c.set(0));
        let result = unsafe { emu_run(ip, [bytes.as_ptr() as u64, 0, 0, 0, 0, 0, 0, 0]) };
        (result, loops::EXECUTED.with(|c| c.get()))
    };
    jit::force(2);
    for on in [false, true, false, true] {
        let (result, used) = call(on);
        assert_eq!(result, 12288);
        assert_eq!(test_last_steps(), 2 + 3 * 12289 + 2);
        assert_eq!(used > 36000, on);
    }
    // A host hook replaces the CALL target. A local short branch does
    // not itself route through the host-call dispatch table.
    let first = unsafe { core::slice::from_raw_parts(ip as *const u8, 32) };
    let mut decoder = iced_x86::Decoder::with_ip(64, first, ip, iced_x86::DecoderOptions::NONE);
    let _ = decoder.decode();
    let head = decoder.decode().near_branch_target();
    CALLS.store(0, Ordering::Relaxed);
    crate::exe::register_native_va(head, hook as *const () as usize);
    let hooked = call(true);
    crate::exe::unregister_native_va(head);
    // The initial MOV can run as a prefix. The CALL must re-enter the
    // dispatcher and never enter the previously stamped scan.
    assert_eq!(CALLS.load(Ordering::Relaxed), 1);
    assert_eq!(hooked, (9001, 1));
    assert!(call(true).1 > 36000);
    loops::FORCE.with(|c| c.set(None));
    jit::force(0);
}

#[test]
fn byte_recurrences_match_at_every_budget_cut() {
    let data: [u8; 1248] = core::array::from_fn(|i| (137 * i + i / 17) as u8);
    for lookup in [false, true] {
        let ip = guest(|a| {
            let mut top = a.create_label();
            a.set_label(&mut top).unwrap();
            if lookup {
                a.movzx(r9d, al).unwrap();
                a.movzx(edx, byte_ptr(rcx)).unwrap();
                a.xor(r9, rdx).unwrap();
                a.shr(eax, 7).unwrap();
                a.xor(eax, dword_ptr(r8 + r9 * 4 + 3)).unwrap();
                a.lea(rcx, qword_ptr(rcx + 1)).unwrap();
                a.sub(r10, 1).unwrap();
            } else {
                a.movsx(edx, byte_ptr(rcx)).unwrap();
                a.or(edx, 0x20).unwrap();
                a.xor(edx, eax).unwrap();
                a.imul_3(eax, edx, -1237).unwrap();
                a.inc(rcx).unwrap();
                a.cmp(rcx, r11).unwrap();
            }
            a.jne(top).unwrap();
        });
        let mut cpu = Cpu::new_zeroed();
        cpu.gpr[0] = 0x8234_5161_9988_3421;
        cpu.gpr[1] = data.as_ptr() as u64;
        cpu.gpr[8] = cpu.gpr[1] + 129;
        cpu.gpr[10] = 19;
        cpu.gpr[11] = cpu.gpr[1] + 19;
        cpu.jx.lb_on = 1;
        cpu.last_bits.fill(16);
        compare_budgets(ip, &cpu, 155, None);
    }
}

#[test]
fn memory_and_register_state_match_across_partial_copy_loops() {
    for near in [false, true] {
        let ip = guest(|a| {
            a.set_prefer_short_branch(!near);
            let mut top = a.create_label();
            a.set_label(&mut top).unwrap();
            a.mov(eax, dword_ptr(rcx)).unwrap();
            a.mov(dword_ptr(rdx), eax).unwrap();
            a.lea(rcx, qword_ptr(rcx + 4)).unwrap();
            a.add(rdx, 4).unwrap();
            a.cmp(rcx, r8).unwrap();
            a.jb(top).unwrap();
        });
        let mut bytes: [u8; 224] = core::array::from_fn(|i| (123 * i + 7) as u8);
        let mut cpu = Cpu::new_zeroed();
        cpu.gpr[0] = u64::MAX;
        cpu.gpr[1] = bytes.as_mut_ptr() as u64;
        cpu.gpr[2] = cpu.gpr[1] + if near { 4 } else { 3 };
        cpu.gpr[8] = cpu.gpr[1] + 87;
        cpu.jx.lb_on = 1;
        cpu.last_bits.fill(16);
        cpu.pfv = 0x88;
        compare_budgets(ip, &cpu, 140, Some(&mut bytes));
    }
}

#[test]
fn register_handler_budget_and_live_flags_match_at_every_cut() {
    let ip = guest(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        a.mov(r8d, eax).unwrap();
        a.add(rax, rdx).unwrap();
        a.xor(rdx, rax).unwrap();
        a.shl(rax, 3).unwrap();
        a.lea(rdx, qword_ptr(rdx + rax * 2 - 11)).unwrap();
        a.add(r8, r9).unwrap();
        a.sub(ecx, 1).unwrap();
        a.jne(top).unwrap();
    });
    let mut cpu = Cpu::new_zeroed();
    cpu.gpr[0] = 0x8234_5161_9988_3421;
    cpu.gpr[1] = 21;
    cpu.gpr[2] = u64::MAX - 3;
    cpu.gpr[9] = 817;
    cpu.cf = true;
    cpu.jx.lb_on = 1;
    cpu.last_bits.fill(8);
    compare_budgets(ip, &cpu, 171, None);
}

#[test]
fn recovered_recurrence_preserves_temporaries_at_arbitrary_budget_cuts() {
    let ip = guest(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        a.movzx(r9d, word_ptr(rcx + rdx)).unwrap();
        a.xor(r9, rax).unwrap();
        a.imul_2(r9, r10).unwrap();
        a.movzx(eax, word_ptr(rcx + rdx + 2)).unwrap();
        a.xor(rax, r9).unwrap();
        a.imul_2(rax, r10).unwrap();
        a.add(rdx, 4).unwrap();
        a.cmp(rdx, 80).unwrap();
        a.jne(top).unwrap();
    });
    let data: [u8; 81] = core::array::from_fn(|i| (i * 29) as u8);
    let mut cpu = Cpu::new_zeroed();
    cpu.gpr[1] = data.as_ptr() as u64 + 1;
    cpu.gpr[10] = 0xf012_3456_789a_bcde;
    cpu.jx.lb_on = 1;
    cpu.last_bits.fill(8);
    compare_budgets(ip, &cpu, 188, None);
}

#[test]
fn vector_moves_preserve_interleaved_stores_at_all_cut_points() {
    let ip = guest(|a| {
        let mut top = a.create_label();
        a.set_label(&mut top).unwrap();
        a.vmovdqu(ymm8, ymmword_ptr(rcx + rdx)).unwrap();
        a.add(rdx, 32).unwrap();
        a.vmovdqu(ymmword_ptr(r8 + rdx - 32), ymm8).unwrap();
        a.cmp(rdx, 512).unwrap();
        a.jne(top).unwrap();
    });
    let mut bytes: [u8; 550] = core::array::from_fn(|i| (i * 201) as u8);
    let mut cpu = Cpu::new_zeroed();
    cpu.gpr[1] = bytes.as_mut_ptr() as u64 + 1;
    cpu.gpr[8] = cpu.gpr[1] + 9;
    cpu.ymm_hi[8] = u128::MAX;
    cpu.jx.ymm_dirty = 1 << 8;
    cpu.jx.lb_on = 1;
    compare_budgets(ip, &cpu, 89, Some(&mut bytes));
}

#[path = "chain_tests.rs"]
mod chain_tests;

#[path = "region_tests.rs"]
mod region_tests;

#[path = "stream_tests.rs"]
mod stream_tests;

#[test]
fn unrolled_shared_seed_and_mixed_vector_prefixes_match_every_cut() {
    let mut data: [u8; 512] = core::array::from_fn(|i| (i * 71 + i / 3) as u8);
    for mixed in [false, true] {
        let ip = guest(|a| {
            let mut top = a.create_label();
            a.set_label(&mut top).unwrap();
            if !mixed {
                a.mov(r11, rdx).unwrap();
                a.vpbroadcastd(ymm0, xmm6).unwrap();
            }
            for i in 0..11 {
                let lane = [ymm1, ymm2, ymm3, ymm0][i % 4];
                let src = if i < 4 { ymm0 } else { lane };
                let base = if mixed { rdx } else { r11 };
                a.vpaddd(lane, src, ymmword_ptr(base + (i * 32) as i32))
                    .unwrap();
                if mixed && i == 1 {
                    a.vpmaxud(ymm0, ymm1, ymm2).unwrap();
                }
            }
            a.vpxor(ymm0, ymm1, ymm2).unwrap();
            a.dec(ecx).unwrap();
            a.jne(top).unwrap();
        });
        let mut cpu = Cpu::new_zeroed();
        cpu.gpr[1] = 4;
        cpu.gpr[2] = data.as_ptr() as u64 + 15;
        cpu.xmm = core::array::from_fn(|i| (i as u128 + 1) << 33);
        cpu.ymm_hi = core::array::from_fn(|i| (i as u128 + 2) << 101);
        cpu.jx.ymm_dirty = u16::MAX;
        cpu.jx.lb_on = 1;
        cpu.cf = true;
        compare_bursts(ip, &cpu, 93, Some(&mut data), loops::VECTOR_TAG);
    }
}
