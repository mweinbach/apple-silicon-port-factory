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
            assert_eq!(bc.arm_tokens[source] as u8, 73 | 128);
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
    for (copy, trailing) in [(true, false), (true, true), (false, false), (false, true)] {
        let extra = usize::from(trailing);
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
                if trailing {
                    a.mov(qword_ptr(r8 - 3), rax).unwrap();
                }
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
            let (tag, mask) = scalar::prepare(&bc.ops, &mut bc.arm_tokens, off, 5 + extra).unwrap();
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
                let mut bytes = [0x55u8; 24];
                let mut cpu = Cpu::new_zeroed();
                cpu.jx.lb_on = 0;
                cpu.rip = head;
                cpu.gpr[0] = u64::MAX;
                cpu.gpr[6] = 0x1234_5678_90ab_cdef;
                cpu.gpr[7] = bytes.as_mut_ptr() as u64;
                cpu.gpr[8] = cpu.gpr[7] + 18;
                cpu.gpr[10] = 0x1234;
                cpu.gpr[13] = index | if copy { 1 << 56 } else { 0 };
                compare_cuts(&mut bc, ips, epoch, &cpu, &mut bytes, 10);
                let mut cut = cpu.clone();
                // Stop before the indirect link, which can evict a direct record.
                let p = unsafe { scalar::run_chain(&mut cut, &bc, start, epoch, 7 + extra as u32) };
                assert_eq!(
                    (p.slot, p.steps, p.done),
                    (lookup, 6 + extra as u32, 4 + extra)
                );
                assert_eq!(
                    bc.scalar_edges.first_token(&bc.ops[source + 1], false),
                    Some(cached)
                );
                assert_eq!(bc.arm_tokens[off], shared);
                let mut full = cpu.clone();
                let p = unsafe { scalar::run_chain(&mut full, &bc, start, epoch, 10) };
                assert_eq!(
                    (p.slot, p.steps, p.table_chains),
                    (if dest == 2 { first } else { second }, 8 + extra as u32, 2)
                );
                assert_eq!(full.gpr[0], ips[dest]);
                assert_eq!(full.gpr[9], dest as u64 - 1);
                if trailing {
                    // With either leading operation the final MOV must
                    // still run, and a guard failure resumes at that MOV.
                    assert_eq!(&bytes[15..23], &ips[dest].to_le_bytes());
                    let mut bad = cpu.clone();
                    bad.gpr[8] = 0;
                    let p = unsafe { scalar::run_chain(&mut bad, &bc, start, epoch, 10) };
                    assert_eq!((p.slot, p.steps, p.done), (lookup, 6, 4));
                    assert_eq!(bad.gpr[0], ips[dest]);
                    assert_eq!((bad.rflags(), bad.pfv), (full.rflags(), full.pfv));
                }

                if !copy {
                    // A store that changes the table must affect this jump.
                    let mut alias = cpu.clone();
                    alias.gpr[7] = slot - 3;
                    alias.gpr[6] = ips[5 - dest].wrapping_sub(base);
                    let p = unsafe { scalar::run_chain(&mut alias, &bc, start, epoch, 10) };
                    assert_eq!(p.slot, if dest == 2 { second } else { first });
                    assert_eq!(alias.gpr[0], ips[5 - dest]);
                    if trailing {
                        // Change an already warmed table entry again. The
                        // leading store determines the target even when
                        // the store after ADD cannot commit.
                        let mut cut = cpu.clone();
                        cut.gpr[7] = slot - 3;
                        cut.gpr[6] = ips[dest].wrapping_sub(base);
                        cut.gpr[8] = 0;
                        let p = unsafe { scalar::run_chain(&mut cut, &bc, start, epoch, 10) };
                        assert_eq!((p.slot, p.steps, p.done), (lookup, 6, 4));
                        assert_eq!(cut.gpr[0], ips[dest]);
                        assert_eq!((cut.rflags(), cut.pfv), (full.rflags(), full.pfv));
                    }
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

#[test]
fn scalar_pointer_advance_reaches_a_checked_table_without_caching_guest_memory() {
    for (copy, spill) in [
        (false, None),
        (true, None),
        (false, Some(rsi)),
        (true, Some(r11)),
    ] {
        let head = guest(|a| {
            let mut check = a.create_label();
            let mut other = a.create_label();
            if copy {
                a.mov(rbx, r11).unwrap();
            } else {
                a.mov(rbx, qword_ptr(rdi + 1)).unwrap();
            }
            a.mov(rsi, qword_ptr(rdi + 10)).unwrap();
            a.add(rsi, 3).unwrap();
            a.jmp(check).unwrap();
            a.set_label(&mut check).unwrap();
            a.add(rbx, 1).unwrap();
            a.movzx(r13d, byte_ptr(rsi + 2)).unwrap();
            a.cmp(r13, 1).unwrap();
            a.ja(other).unwrap();
            if let Some(value) = spill {
                a.mov(qword_ptr(rdi + 19), value).unwrap();
            }
            a.lea(rcx, qword_ptr(rdx)).unwrap();
            a.movsxd(rax, dword_ptr(rcx + r13 * 4)).unwrap();
            a.add(rax, rcx).unwrap();
            a.jmp(rax).unwrap();
            a.mov(r9d, 1).unwrap();
            a.jmp(r10).unwrap();
            a.set_label(&mut other).unwrap();
            a.mov(r9d, 2).unwrap();
            a.jmp(r10).unwrap();
        });
        let (mut bc, ips, epoch) = stamp::<5>(head);
        let [start, check, table, default, other] = ips.map(BlockCache::slot);
        let off = bc.index[start].off as usize;
        assert_eq!(
            bc.arm_tokens[off] as u8,
            if copy { 45 | 128 } else { 44 | 128 }
        );
        let lookup = bc.index[table].off as usize;
        let base = head + 1025;
        // Give the resolved LEA the same absolute base as the real
        // decoder. Use unaligned table entries and change them on hits.
        let prefix = usize::from(spill.is_some());
        bc.ops[lookup + prefix].base = fast::RNONE;
        bc.ops[lookup + prefix].disp = base as i64;
        let (tag, mask) = scalar::prepare(&bc.ops, &mut bc.arm_tokens, lookup, 4 + prefix).unwrap();
        bc.index[table].burst_tag = tag;
        bc.index[table].burst_data = mask;
        let shared = bc.arm_tokens[lookup];
        let mut data = [0u8; 64];
        let mut cpu = Cpu::new_zeroed();
        cpu.rip = head;
        cpu.gpr[7] = data.as_mut_ptr() as u64;
        cpu.gpr[10] = 0x1234;
        cpu.gpr[11] = u64::MAX;
        cpu.gpr[13] = u64::MAX;
        data[1..9].copy_from_slice(&u64::MAX.to_le_bytes());
        for (index, offset, dest) in [(0, 25, 3), (1, 31, 4), (1, 49, 3), (0, 43, 4), (2, 25, 4)] {
            data[19..27].fill(0);
            let source = cpu.gpr[7] + offset;
            data[10..18].copy_from_slice(&source.to_le_bytes());
            data[offset as usize + 5] = index;
            if index <= 1 {
                let slot = base + u64::from(index) * 4;
                let rel = ips[dest].wrapping_sub(base) as i32;
                unsafe { core::ptr::write_unaligned(slot as *mut i32, rel) };
            }
            for track in [1, 0] {
                cpu.jx.lb_on = track;
                compare_cuts(&mut bc, ips, epoch, &cpu, &mut data, 16);
            }
            data[19..27].fill(0);
            let mut run = cpu.clone();
            let p = unsafe { scalar::run_chain(&mut run, &bc, start, epoch, 16) };
            assert_eq!(p.slot, if dest == 3 { default } else { other });
            assert_eq!(p.table_chains, if index <= 1 { 3 } else { 2 });
            assert_eq!(run.gpr[3], 0);
            assert_eq!(run.gpr[6], source + 3);
            assert_eq!(run.gpr[9], dest as u64 - 2);
            assert_eq!(run.gpr[13], u64::from(index));
            let stored = match spill {
                Some(reg) if index <= 1 && reg == rsi => source + 3,
                Some(_) if index <= 1 => u64::MAX,
                _ => 0,
            };
            assert_eq!(&data[19..27], &stored.to_le_bytes());
            assert_eq!(bc.arm_tokens[lookup], shared);
            if index <= 1 {
                // Check both direct records before an indirect hit can
                // replace either slot in the shared edge cache.
                let mut cut = cpu.clone();
                let p =
                    unsafe { scalar::run_chain(&mut cut, &bc, start, epoch, 12 + prefix as u32) };
                assert_eq!(
                    (p.slot, p.steps, p.done),
                    (table, 11 + prefix as u32, 3 + prefix)
                );
                let count = bc.arm_tokens[bc.index[check].off as usize];
                assert_eq!(
                    bc.scalar_edges.first_token(&bc.ops[off + 3], true),
                    Some(count | 1)
                );
                let branch = &bc.ops[bc.index[check].off as usize + 3];
                assert_eq!(
                    bc.scalar_edges.first_token(branch, false),
                    Some(if spill.is_some() {
                        (shared & 0xff00) | (72 | 128)
                    } else {
                        shared | 0x4000
                    })
                );
            }
        }

        // A failed second guard can commit the copy, never the ADD.
        // The load-first variant must stop before either memory access.
        cpu.gpr[7] = 0;
        cpu.gpr[6] = 42;
        cpu.gpr[3] = 7;
        cpu.cf = true;
        let flags = (cpu.rflags(), cpu.pfv);
        let p = unsafe { scalar::run_chain(&mut cpu, &bc, start, epoch, 16) };
        assert_eq!(p.done, usize::from(copy));
        assert_eq!(cpu.gpr[3], if copy { u64::MAX } else { 7 });
        assert_eq!(cpu.gpr[6], 42);
        assert_eq!((cpu.rflags(), cpu.pfv), flags);
    }
}

#[test]
fn scalar_trailing_spill_reuses_only_a_live_pointer_and_rechecks_the_slot() {
    for (pointer, stored, live) in [
        (rsi, rsi, true),
        (rsi, r11, false), // different store source
        (rcx, rcx, false), // LEA replaced the pointer
        (rax, rax, false), // MOVSXD and ADD replaced it
        (r13, r13, false), // the byte load replaced it
    ] {
        let head = guest(|a| {
            let mut other = a.create_label();
            a.inc(rbx).unwrap();
            a.movzx(r13d, byte_ptr(pointer + 1)).unwrap();
            a.cmp(r13, 1).unwrap();
            a.ja(other).unwrap();
            a.lea(rcx, qword_ptr(rdx)).unwrap();
            a.movsxd(rax, dword_ptr(rcx + r13 * 4)).unwrap();
            a.add(rax, rcx).unwrap();
            a.mov(qword_ptr(rdi + 3), stored).unwrap();
            a.jmp(rax).unwrap();
            a.mov(r9d, 1).unwrap();
            a.jmp(r10).unwrap();
            a.set_label(&mut other).unwrap();
            a.mov(r9d, 2).unwrap();
            a.jmp(r10).unwrap();
        });
        let (mut bc, ips, epoch) = stamp::<4>(head);
        let slots = ips.map(BlockCache::slot);
        let [start, table, ..] = slots;
        let off = bc.index[table].off as usize;
        let branch = bc.index[start].off as usize + 3;
        let mut data = [0u8; 48];
        let mut cpu = Cpu::new_zeroed();
        cpu.rip = head;
        cpu.gpr[7] = data.as_mut_ptr() as u64;
        cpu.gpr[10] = 0x1234;
        cpu.gpr[11] = u64::MAX;
        cpu.jx.lb_on = 0;
        for base in [head + 1024, head + 1037] {
            // As with an actual RIP-relative LEA, the resolved address
            // is fixed for this graph, but the displacement is mutable.
            bc.ops[off].base = fast::RNONE;
            bc.ops[off].disp = base as i64;
            let stamp = scalar::prepare(&bc.ops, &mut bc.arm_tokens, off, 5).unwrap();
            (bc.index[table].burst_tag, bc.index[table].burst_data) = stamp;
            let shared = bc.arm_tokens[off];
            assert_eq!(shared >> 12, 3);
            bc.scalar_edges.publish(stamp.0);
            let slot = base + 4;
            for (pos, dest) in [(16, 2), (24, 2), (32, 3), (16, 2)] {
                let source = cpu.gpr[7] + pos;
                for reg in [0, 1, 6, 13] {
                    cpu.gpr[reg] = source;
                }
                data[pos as usize + 1] = 1;
                let displacement = ips[dest].wrapping_sub(base);
                unsafe { core::ptr::write_unaligned(slot as *mut i32, displacement as i32) };
                // A budget cut before the indirect jump isolates the
                // direct proof, even if the two bank records collide.
                let mut cut = cpu.clone();
                let p = unsafe { scalar::run_chain(&mut cut, &bc, start, epoch, 9) };
                assert_eq!((p.slot, p.steps, p.done), (table, 8, 4));
                assert_eq!(
                    bc.scalar_edges.first_token(&bc.ops[branch], false),
                    Some(shared | if live { 0xc000 } else { 0x4000 })
                );
                let mut run = cpu.clone();
                let p = unsafe { scalar::run_chain(&mut run, &bc, start, epoch, 12) };
                assert_eq!((p.slot, p.table_chains), (slots[dest], 2));
                assert_eq!((run.gpr[0], run.gpr[9]), (ips[dest], dest as u64 - 1));
                let expected = bc.arm_tokens[bc.index[slots[dest]].off as usize];
                assert_eq!(
                    bc.scalar_edges.relative_token(slot, ips[dest]),
                    Some(expected)
                );
                assert_eq!(bc.scalar_edges.relative_token(slot, ips[5 - dest]), None);
                assert_eq!(bc.arm_tokens[off], shared);
                if live {
                    assert_eq!(&data[3..11], &source.to_le_bytes());
                }
                let mut bad = cpu.clone();
                bad.gpr[7] = 0;
                let p = unsafe { scalar::run_chain(&mut bad, &bc, start, epoch, 12) };
                assert_eq!(
                    (p.slot, p.steps, p.done, bad.gpr[0]),
                    (table, 7, 3, ips[dest])
                );
                let mut flags = cpu.clone();
                flags.update_flags_add(displacement, base, 64);
                assert_eq!((bad.rflags(), bad.pfv), (flags.rflags(), flags.pfv));
            }
            for track in [1, 0] {
                cpu.jx.lb_on = track;
                compare_cuts(&mut bc, ips, epoch, &cpu, &mut data, 12);
            }
            // Store over the just-read entry. This transfer observes the
            // old displacement. The next visit must see the new bytes.
            cpu.gpr[7] = slot - 3;
            let mut alias = cpu.clone();
            let p = unsafe { scalar::run_chain(&mut alias, &bc, start, epoch, 12) };
            assert_eq!(p.slot, slots[2]);
            let actual = unsafe { core::ptr::read_unaligned(slot as *const i32) };
            let mut next = cpu.clone();
            unsafe { scalar::run_chain(&mut next, &bc, start, epoch, 12) };
            assert_eq!(next.gpr[0], base.wrapping_add_signed(i64::from(actual)));
            bc.scalar_edges.invalidate();
            assert_eq!(bc.scalar_edges.relative_token(slot, ips[2]), None);
            cpu.gpr[7] = data.as_mut_ptr() as u64;
        }
    }
}
