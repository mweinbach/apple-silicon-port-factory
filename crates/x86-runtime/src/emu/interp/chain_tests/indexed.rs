//! Exercise live operands on both sides of a byte-range check. The
//! generic FastOp run uses the same decoded graph and guest addresses.
use super::transfers::compare_cuts;
use super::*;

#[test]
fn scalar_counted_byte_uses_only_a_matching_pointer_and_retires_the_counter_on_a_miss() {
    for increment in [false, true] {
        for matching in [false, true] {
            let head = guest(|a| {
                let mut check = a.create_label();
                let mut out = a.create_label();
                a.add(if matching { rsi } else { r14 }, 24).unwrap();
                a.jmp(check).unwrap();
                a.set_label(&mut check).unwrap();
                if increment { a.inc(rbx) } else { a.add(rbx, 1) }.unwrap();
                a.movzx(r13d, byte_ptr(rsi + 3)).unwrap();
                a.cmp(r13, 128).unwrap();
                a.ja(out).unwrap();
                a.mov(r9d, 1).unwrap();
                a.jmp(r10).unwrap();
                a.set_label(&mut out).unwrap();
                a.mov(r9d, 2).unwrap();
                a.jmp(r10).unwrap();
            });
            let (mut bc, ips, epoch) = stamp::<4>(head);
            let [start, check, low, high] = ips.map(BlockCache::slot);
            let source = bc.index[start].off as usize;
            let off = bc.index[check].off as usize;
            let shared = bc.arm_tokens[off];
            assert_eq!(shared as u8, 22 | 128);
            for (byte, counter) in [(0, 0), (128, u64::MAX), (129, i64::MAX as u64), (255, 42)] {
                let mut bytes = [byte; 8];
                let mut cpu = Cpu::new_zeroed();
                cpu.rip = head;
                cpu.gpr[3] = counter;
                cpu.gpr[6] = bytes.as_mut_ptr() as u64 - if matching { 24 } else { 0 };
                cpu.gpr[10] = 0x1234;
                cpu.gpr[13] = u64::MAX;
                cpu.gpr[14] = 7;
                cpu.last_bits.fill(16);
                for track in [1, 0] {
                    cpu.jx.lb_on = track;
                    compare_cuts(&mut bc, ips, epoch, &cpu, &mut bytes, 10);
                }
                let p = unsafe { scalar::run_chain(&mut cpu, &bc, start, epoch, 10) };
                assert_eq!((p.steps, p.table_chains), (7, 2));
                assert_eq!(p.slot, if byte <= 128 { low } else { high });
                assert_eq!(cpu.gpr[13], u64::from(byte));
                assert_eq!(cpu.gpr[3], counter.wrapping_add(1));
                assert_eq!(bc.arm_tokens[off], shared);
                assert_eq!(
                    bc.scalar_edges.first_token(&bc.ops[source + 1], true),
                    Some(shared | u16::from(matching))
                );
            }
            for initial in [0, 0u64.wrapping_sub(24)] {
                for counter in [0, u64::MAX, i64::MAX as u64] {
                    let mut cpu = Cpu::new_zeroed();
                    cpu.rip = head;
                    cpu.jx.lb_on = 0;
                    cpu.gpr[3] = counter;
                    cpu.gpr[6] = initial;
                    cpu.gpr[13] = 0x1234;
                    cpu.gpr[14] = initial;
                    let mut reference = cpu.clone();
                    for op in [&bc.ops[source], &bc.ops[off]] {
                        assert!(matches!(
                            unsafe { fast::exec(&mut reference, op) },
                            fast::Fx::Done
                        ));
                    }
                    let p = unsafe { scalar::run_chain(&mut cpu, &bc, start, epoch, 10) };
                    assert_eq!((p.slot, p.steps, p.done, p.table_chains), (check, 3, 1, 1));
                    assert_eq!(cpu.gpr, reference.gpr);
                    assert_eq!((cpu.rflags(), cpu.pfv), (reference.rflags(), reference.pfv));
                }
            }
            // If the increment changes the load address, the load must
            // see the new value. If the predicate changes, keep it intact.
            let saved = bc.ops[off + 1].base;
            bc.ops[off + 1].base = bc.ops[off].r0;
            scalar::prepare(&bc.ops, &mut bc.arm_tokens, off, 4).unwrap();
            assert_ne!(bc.arm_tokens[off], shared);
            bc.ops[off + 1].base = saved;
            bc.ops[off + 3].x = 7;
            scalar::prepare(&bc.ops, &mut bc.arm_tokens, off, 4).unwrap();
            assert_ne!(bc.arm_tokens[off], shared);
        }
    }
}

#[test]
fn scalar_relative_index_survives_a_zero_extending_copy_or_a_real_spill() {
    for copy in [true, false] {
        for matching in [false, true] {
            let head = guest(|a| {
                let mut second = a.create_label();
                a.cmp(if matching { r13d } else { r12d }, 3).unwrap();
                a.ja(second).unwrap();
                if copy {
                    a.mov(eax, r13d).unwrap();
                } else {
                    a.mov(qword_ptr(rdi + 3), rsi).unwrap();
                }
                a.lea(rcx, qword_ptr(rdx)).unwrap();
                if copy {
                    a.movsxd(rax, dword_ptr(rcx + rax * 4)).unwrap();
                } else {
                    a.movsxd(rax, dword_ptr(rcx + r13 * 4)).unwrap();
                }
                a.add(rax, rcx).unwrap();
                a.jmp(rax).unwrap();
                a.mov(r9d, 1).unwrap();
                a.jmp(r10).unwrap();
                a.set_label(&mut second).unwrap();
                a.mov(r9d, 2).unwrap();
                a.jmp(r10).unwrap();
            });
            let (mut bc, ips, epoch) = stamp::<4>(head);
            let [start, lookup, first, second] = ips.map(BlockCache::slot);
            let source = bc.index[start].off as usize;
            let off = bc.index[lookup].off as usize;
            let base = head + 1025;
            bc.ops[off + 1].base = fast::RNONE;
            bc.ops[off + 1].disp = base as i64;
            let (tag, mask) = scalar::prepare(&bc.ops, &mut bc.arm_tokens, off, 5).unwrap();
            bc.index[lookup].burst_tag = tag;
            bc.index[lookup].burst_data = mask;
            let shared = bc.arm_tokens[off];
            let cached = if matching {
                (shared & 0xff00) | (if copy { 71 } else { 72 }) | 128
            } else {
                shared
            };
            for (index, dest) in [(0, 2), (1, 3), (1, 2), (0, 3)] {
                let slot = base + index * 4;
                let delta = ips[dest].wrapping_sub(base) as i32;
                unsafe { core::ptr::write_unaligned(slot as *mut i32, delta) };
                let mut bytes = [0x55u8; 16];
                let mut cpu = Cpu::new_zeroed();
                cpu.jx.lb_on = 0;
                cpu.rip = head;
                cpu.gpr[0] = u64::MAX;
                cpu.gpr[6] = 0x1234_5678_90ab_cdef;
                cpu.gpr[7] = bytes.as_mut_ptr() as u64;
                cpu.gpr[10] = 0x1234;
                cpu.gpr[13] = index | if copy { 1 << 56 } else { 0 };
                compare_cuts(&mut bc, ips, epoch, &cpu, &mut bytes, 10);
                let mut cut = cpu.clone();
                // Stop before the indirect link, which can evict a direct record.
                let p = unsafe { scalar::run_chain(&mut cut, &bc, start, epoch, 7) };
                assert_eq!((p.slot, p.steps, p.done), (lookup, 6, 4));
                assert_eq!(
                    bc.scalar_edges.first_token(&bc.ops[source + 1], false),
                    Some(cached)
                );
                assert_eq!(bc.arm_tokens[off], shared);
                let mut full = cpu.clone();
                let p = unsafe { scalar::run_chain(&mut full, &bc, start, epoch, 10) };
                assert_eq!(
                    (p.slot, p.steps, p.table_chains),
                    (if dest == 2 { first } else { second }, 8, 2)
                );
                assert_eq!(full.gpr[0], ips[dest]);
                assert_eq!(full.gpr[9], dest as u64 - 1);

                if !copy {
                    // A store that changes the table must affect this jump.
                    let mut alias = cpu.clone();
                    alias.gpr[7] = slot - 3;
                    alias.gpr[6] = ips[5 - dest].wrapping_sub(base);
                    let p = unsafe { scalar::run_chain(&mut alias, &bc, start, epoch, 10) };
                    assert_eq!(p.slot, if dest == 2 { second } else { first });
                    assert_eq!(alias.gpr[0], ips[5 - dest]);
                    for before_store in [true, false] {
                        let mut bad = cpu.clone();
                        if before_store {
                            bad.gpr[7] = 0;
                        } else {
                            bad.gpr[13] |= 1 << 56;
                        }
                        let mut expected = bad.clone();
                        expected.update_flags_sub(if matching { index } else { 0 }, 3, 32);
                        let p = unsafe { scalar::run_chain(&mut bad, &bc, start, epoch, 10) };
                        assert_eq!((p.slot, p.done), (lookup, if before_store { 0 } else { 2 }));
                        assert_eq!(bad.gpr[1], if before_store { 0 } else { base });
                        assert_eq!(bad.gpr[0], u64::MAX);
                        assert_eq!(bad.rflags(), expected.rflags());
                    }
                }
            }
        }
    }
}
