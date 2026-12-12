//! Compare complete CPU state with the scalar FastOp path, including flags the
//! guest loop itself never observes and widths used only by host-call bridges.

use super::*;
use iced_x86::{code_asm::*, Decoder, DecoderOptions};

const BASE: u64 = 0x1_2000;

fn decode(code: &[u8]) -> Vec<FastOp> {
    let mut ops: Vec<FastOp> = Decoder::with_ip(64, code, BASE, DecoderOptions::NONE)
        .into_iter()
        .map(|ins| {
            assert!(!ins.is_invalid());
            lower(&ins)
        })
        .collect();
    fuse(&mut ops);
    ops
}

fn assemble(f: impl FnOnce(&mut CodeAssembler)) -> Vec<FastOp> {
    let mut a = CodeAssembler::new(64).unwrap();
    f(&mut a);
    decode(&a.assemble(BASE).unwrap())
}

fn input() -> Cpu {
    let mut cpu = Cpu::new_zeroed();
    cpu.gpr = core::array::from_fn(|i| u64::MAX.wrapping_sub(787 * i as u64));
    cpu.jx.lb_on = 1;
    cpu.last_bits = core::array::from_fn(|i| [8, 16, 64][i % 3]);
    cpu.xmm = core::array::from_fn(|i| u128::MAX - 123 * i as u128);
    cpu.ymm_hi = core::array::from_fn(|i| 0x7fc0_0015_8000_0001 + i as u128);
    cpu.jx.ymm_dirty = u16::MAX;
    cpu.cf = true;
    cpu.pfv = 0xf1;
    cpu.sf = true;
    cpu.of = true;
    cpu.df = true;
    cpu.rip = BASE;
    cpu
}

fn same(a: &Cpu, b: &Cpu) {
    assert_eq!(a.gpr, b.gpr);
    assert_eq!(a.last_bits, b.last_bits);
    assert_eq!(a.rflags(), b.rflags());
    assert_eq!(a.pfv, b.pfv);
    assert_eq!(a.rip, b.rip);
    assert_eq!(a.xmm, b.xmm);
    assert_eq!(a.ymm_hi, b.ymm_hi);
    assert_eq!(a.jx.ymm_dirty, b.jx.ymm_dirty);
    assert_eq!(a.jx.zmm_hi_dirty, b.jx.zmm_hi_dirty);
    assert_eq!(a.jx.mxcsr, b.jx.mxcsr);
}

fn compare(ops: &[FastOp], cpu: &Cpu, limit: u32, memory: &mut [u8]) -> u32 {
    let mut plans = Plans::default();
    let id = plans.prepare(ops, 314).expect("expected loop");
    let original = memory.to_vec();
    use crate::emu::avx512::{avx512_restore, avx512_snapshot};
    let ext = avx512_snapshot();
    let mut reference = cpu.clone();
    let mut count = 0;
    while count < limit && reference.rip == BASE {
        for op in ops {
            assert_eq!(reference.rip, op.ip);
            reference.rip += u64::from(op.len);
            match unsafe { exec(&mut reference, op) } {
                Fx::Done | Fx::FuseJcc => {}
                Fx::JccNear(target) => reference.rip = target,
                _ => panic!("unexpected control transfer"),
            }
        }
        count += 1;
    }
    let expected = memory.to_vec();
    let expected_ext = avx512_snapshot();
    avx512_restore(ext);
    memory.copy_from_slice(&original);
    let mut actual = cpu.clone();
    let trips = unsafe { plans.run(&mut actual, id, 314, ops.len(), limit * ops.len() as u32) };
    assert_eq!(trips, count);
    if trips != 0 {
        let branch = ops.last().unwrap();
        actual.rip = branch.ip + u64::from(branch.len);
        if let Fx::JccNear(target) = unsafe { exec(&mut actual, branch) } {
            actual.rip = target;
        }
    }
    let actual_ext = avx512_snapshot();
    avx512_restore(ext);
    assert_eq!(actual_ext, expected_ext);
    same(&actual, &reference);
    assert_eq!(memory, expected);
    trips
}

// INC RAX, CMP byte ptr [RCX + RAX], 0, JNE start.
const SCAN_BYTES: &[u8] = &[0x48, 0xff, 0xc0, 0x80, 0x3c, 0x01, 0, 0x75, 0xf7];

#[test]
fn replacement_protects_recent_plans_and_rechecks_index_ownership() {
    let mut bc = BlockCache::new();
    let epoch = bc.sync_fast_gen(MODE_BIT);
    let ops = decode(SCAN_BYTES);
    let mut slots = Vec::new();
    let mut ip = BASE;
    for i in 0..MAX_PLANS + 4 {
        while bc.index[BlockCache::slot(ip)].ip != 0 {
            ip += 16;
        }
        let slot = BlockCache::slot(ip);
        let off = i * ops.len();
        for (op, original) in bc.ops[off..].iter_mut().zip(&ops) {
            *op = *original;
            op.ip += ip - BASE;
        }
        bc.ops[off + 2].imm = ip;
        bc.index[slot] = BlkEntry {
            ip,
            off: off as u32,
            len: 3,
            fast_gen: epoch,
            burst_tag: TAG,
            ..Default::default()
        };
        slots.push(slot);
        ip += 16;
    }
    let stamp = |bc: &mut BlockCache, i: usize| {
        let slot = slots[i];
        let off = bc.index[slot].off;
        let ops = &bc.ops[off as usize..off as usize + 3];
        let id = bc
            .loops
            .prepare_cached(ops, off, &bc.ops, &mut bc.index, epoch)
            .unwrap();
        bc.index[slot].burst_data = id;
        bc.index[slot].fast_gen = epoch;
        id
    };
    for i in 0..MAX_PLANS {
        assert_eq!(stamp(&mut bc, i), i as u16);
    }
    let mut cpu = input();
    let bytes = [0u8; 4];
    cpu.gpr[0] = u64::MAX;
    cpu.gpr[1] = bytes.as_ptr() as u64;
    assert_eq!(unsafe { bc.loops.run(&mut cpu, 0, 0, 3, 6) }, 1);
    // The first plan has actually run. The next slot is cold and its
    // old id must be harmless even if a stale caller retains it.
    assert_eq!(stamp(&mut bc, MAX_PLANS), 1);
    assert_eq!(bc.index[slots[0]].fast_gen, epoch);
    assert_eq!(bc.index[slots[1]].fast_gen, 0);
    let before = cpu.clone();
    assert_eq!(unsafe { bc.loops.run(&mut cpu, 1, 3, 3, 6) }, 0);
    same(&cpu, &before);
    // Collided indices, other tags, and different ids stay untouched.
    bc.index[slots[2]].ip += 1;
    bc.index[slots[3]].burst_tag = ENTRY_TAG;
    bc.index[slots[4]].burst_data = 14;
    bc.index[slots[5]].burst_tag = SPLIT_TAG;
    for (i, head) in [1, MAX_PLANS + 1, MAX_PLANS + 2, MAX_PLANS + 3]
        .into_iter()
        .enumerate()
    {
        assert_eq!(stamp(&mut bc, head), i as u16 + 2);
    }
    for &slot in &slots[..5] {
        assert_eq!(bc.index[slot].fast_gen, epoch);
    }
    assert_eq!(bc.index[slots[5]].fast_gen, 0);
    assert_eq!(bc.loops.slots.len(), MAX_PLANS);
    assert!(
        bc.loops.slots.capacity() * core::mem::size_of::<Option<Slot>>()
            + bc.loops.free.capacity() * core::mem::size_of::<u16>()
            <= TABLE_BYTES
    );
}

#[test]
fn variable_payload_pressure_can_retire_several_plans_for_one_new_head() {
    // The register temporary holds a sum, so the final iteration must
    // retain its instruction stream for replay.
    let reduction = |groups: i32| {
        assemble(|a| {
            let mut top = a.create_label();
            a.set_label(&mut top).unwrap();
            for i in 0..groups {
                a.movdqu(xmm3, xmmword_ptr(rcx + i * 32)).unwrap();
                a.paddd(xmm3, xmmword_ptr(rcx + i * 32 + 16)).unwrap();
                a.paddd(xmm0, xmm3).unwrap();
            }
            a.add(rcx, groups * 32).unwrap();
            a.cmp(rcx, rdx).unwrap();
            a.jne(top).unwrap();
        })
    };
    let (medium, large) = (reduction(4), reduction(18));
    let mut plans = Plans::default();
    plans.prepare(&medium, 0).unwrap();
    let cost = plans.heap_bytes;
    assert!(cost != 0);
    let capacity = (TABLE_BYTES / cost).min(MAX_PLANS);
    for i in 1..capacity {
        plans.prepare(&medium, i as u32).unwrap();
    }
    let mut evictions = Vec::new();
    plans
        .insert(&large, capacity as u32, |id, _| evictions.push(id))
        .unwrap();
    assert!(evictions.len() > 1);
    assert_eq!(plans.free.len(), evictions.len() - 1);
    let occupied: usize = plans
        .slots
        .iter()
        .flatten()
        .map(|s| s.kernel.heap_bytes())
        .sum();
    assert_eq!(plans.heap_bytes, occupied);
    assert!(occupied <= TABLE_BYTES);
    for off in 0..plans.free.len() {
        plans
            .prepare(&decode(SCAN_BYTES), (capacity + off + 1) as u32)
            .unwrap();
    }
    assert!(plans.free.is_empty());
    assert_eq!(plans.slots.len(), capacity);
    plans.clear();
    assert_eq!((plans.hand, plans.heap_bytes), (0, 0));
}

#[test]
fn scan_flags_widths_stride_alignment_and_early_exit() {
    for width in [8, 16, 32, 64] {
        for equal in [false, true] {
            let ops = assemble(|a| {
                let mut top = a.create_label();
                a.set_label(&mut top).unwrap();
                a.inc(rdx).unwrap();
                match width {
                    8 => a.cmp(byte_ptr(rcx + rdx + 3), r8b),
                    16 => a.cmp(word_ptr(rcx + rdx * 2 + 3), r8w),
                    32 => a.cmp(dword_ptr(rcx + rdx * 4 + 3), r8d),
                    _ => a.cmp(qword_ptr(rcx + rdx * 8 + 3), r8),
                }
                .unwrap();
                if equal { a.je(top) } else { a.jne(top) }.unwrap();
            });
            for skew in 0..8 {
                for stop in [0, 1, 12, 31] {
                    let mut bytes = [0u8; 320];
                    let mut cpu = input();
                    cpu.jx.lb_on = (skew & 1) as u8;
                    cpu.gpr[1] = bytes.as_mut_ptr() as u64 + skew as u64;
                    cpu.gpr[2] = u64::MAX;
                    cpu.gpr[8] = 0x807f_ffe2_8001_80ff;
                    let n = width / 8;
                    for i in 0..=stop {
                        let start = skew + 3 + i * n;
                        let v = if (i == stop) != equal {
                            cpu.gpr[8]
                        } else {
                            0x7fff_ffff_7fff_7f00
                        };
                        bytes[start..start + n].copy_from_slice(&v.to_le_bytes()[..n]);
                    }
                    for limit in [0, 1, 4, 32, 103] {
                        let trips = compare(&ops, &cpu, limit, &mut bytes);
                        assert_eq!(trips, limit.min(1 + stop as u32));
                    }
                }
            }
        }
    }
}

#[test]
fn scan_requires_a_valid_plan_epoch_and_ordinary_addresses() {
    let ops = decode(SCAN_BYTES);
    let mut plans = Plans::default();
    let id = plans.prepare(&ops, 12).unwrap();
    let original = input();
    for (slot, off, len, budget) in [
        (id, 11, 3, 20),
        (id, 12, 4, 20),
        (1, 12, 3, 20),
        (id, 12, 3, 2),
    ] {
        let mut actual = original.clone();
        assert_eq!(unsafe { plans.run(&mut actual, slot, off, len, budget) }, 0);
        same(&actual, &original);
    }
    for p in [0x10, 0xffff, 0x7fff_ffff_ffff, 0x8000_0000_0000, u64::MAX] {
        let mut before = input();
        before.gpr[1] = p;
        let mut actual = before.clone();
        assert_eq!(unsafe { plans.run(&mut actual, id, 12, 3, 300) }, 0);
        same(&actual, &before);
    }
    for change in 0..12 {
        let mut bad = ops.clone();
        match change {
            0 => bad[0].r0 = 4,
            1 => bad[0].w = 32,
            2 => bad[0].r0 = 9,
            3 => bad[1].base |= B_GS,
            4 => bad[1].base |= B_ADDR32,
            5 => bad[1].x = A_TEST,
            6 => bad[1].kind = K_ATOMIC,
            7 => bad[2].imm += 1,
            8 => bad[2].x = 11,
            9 => bad[2].kind = K_CALL,
            10 => {
                bad[1].kind = K_ALU_MR;
                bad[1].r1 = 0;
            }
            _ => bad[1].w = 128,
        }
        assert_eq!(plans.prepare(&bad, 2), None, "change={change}");
    }
    for off in 1..MAX_PLANS {
        assert!(plans.prepare(&ops, off as u32).is_some());
    }
    assert_eq!(plans.prepare(&ops, 90), Some(0));
    assert_eq!(plans.slots.len(), MAX_PLANS);
    plans.clear();
    assert_eq!(
        unsafe { plans.run(&mut original.clone(), id, 12, 3, 99) },
        0
    );
    assert_eq!(plans.prepare(&ops, 90), Some(0));
}

#[cfg(target_vendor = "apple")]
fn before_guard_page<T>(run: impl FnOnce(*mut u8) -> T) -> T {
    unsafe extern "C" {
        fn getpagesize() -> i32;
        fn mmap(addr: *mut u8, len: usize, prot: i32, flags: i32, fd: i32, off: i64) -> *mut u8;
        fn mprotect(addr: *mut u8, len: usize, prot: i32) -> i32;
        fn munmap(addr: *mut u8, len: usize) -> i32;
    }
    // SAFETY: two new private anonymous pages, only the first writable.
    // No Rust references into the mapping survive munmap.
    unsafe {
        let size = getpagesize() as usize;
        let p = mmap(core::ptr::null_mut(), 2 * size, 3, 0x1002, -1, 0);
        assert!(!p.is_null() && p as isize != -1);
        assert_eq!(mprotect(p.add(size), size, 0), 0);
        let result = run(p.add(size));
        assert_eq!(munmap(p, 2 * size), 0);
        result
    }
}

#[cfg(target_vendor = "apple")]
#[test]
fn scan_stops_at_last_byte_before_inaccessible_page() {
    let ops = decode(SCAN_BYTES);
    let mut plans = Plans::default();
    let id = plans.prepare(&ops, 0).unwrap();
    before_guard_page(|end| unsafe {
        let start = end.sub(17);
        core::ptr::write_bytes(start, 0x41, 16);
        let mut cpu = input();
        cpu.gpr[1] = start as u64;
        let result = crate::emu::verify::run_guarded(|| plans.run(&mut cpu, id, 0, 3, 8192));
        assert_eq!(result, Ok(17));
        assert_eq!(cpu.gpr[0], 16);
        assert!(cpu.zf);
    });

    // Both start aligned. A one-byte stride makes alternate comparisons
    // unaligned, while the two-byte stride stays aligned up to the guard.
    for stride in [1, 2] {
        let ops = assemble(|a| {
            let mut top = a.create_label();
            a.set_label(&mut top).unwrap();
            a.inc(rdx).unwrap();
            a.cmp(word_ptr(rcx + rdx * stride), r8w).unwrap();
            a.jne(top).unwrap();
        });
        let id = plans.prepare(&ops, 0).unwrap();
        before_guard_page(|end| unsafe {
            let start = end.sub(64);
            core::ptr::write_bytes(start, 0x41, 62);
            let mut cpu = input();
            cpu.gpr[1] = start as u64;
            cpu.gpr[2] = u64::MAX;
            cpu.gpr[8] = 0;
            let result = crate::emu::verify::run_guarded(|| plans.run(&mut cpu, id, 0, 3, 8192));
            let last = 62 / stride as u32;
            assert_eq!(result, Ok(last + 1));
            assert_eq!(cpu.gpr[2], u64::from(last));
            assert!(cpu.zf);
        });
    }
}

#[path = "hash_tests.rs"]
mod hash_tests;

#[path = "stream_tests.rs"]
mod stream_tests;

#[path = "register_tests.rs"]
mod register_tests;

#[path = "fold_tests.rs"]
mod fold_tests;

#[path = "vector_tests.rs"]
mod vector_tests;

#[path = "transfer_order_tests.rs"]
mod transfer_order_tests;

#[path = "indexed_tests.rs"]
mod indexed_tests;

#[path = "record_tests.rs"]
mod record_tests;

#[path = "product_tests.rs"]
mod product_tests;

#[path = "predicate_tests.rs"]
mod predicate_tests;

#[path = "mapped_tests.rs"]
mod mapped_tests;

#[path = "coupled_tests.rs"]
mod coupled_tests;

#[path = "indirect_tests.rs"]
mod indirect_tests;

#[path = "normalize_tests.rs"]
mod normalize_tests;

#[path = "batch_tests.rs"]
mod batch_tests;

#[path = "weighted_tests.rs"]
mod weighted_tests;

#[path = "bit_tables_tests.rs"]
mod bit_tables_tests;

#[path = "scalar_tests.rs"]
mod scalar_tests;

#[path = "frame_tests.rs"]
mod frame_tests;

#[path = "float_tests.rs"]
mod float_tests;

#[path = "recurrence_tests.rs"]
mod recurrence_tests;
