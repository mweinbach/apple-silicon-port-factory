//! Exercise the same base-relative rows at an exact guard cut, on a
//! high aligned slow path, and at every byte alignment within a qword.
use super::*;

#[test]
fn scalar_base_access_rechecks_slow_addresses_before_reading_or_writing() {
    let mut words = [0_u64; 5];
    let mut cpu = input();
    for id in [99, 100, 101, 103, 104, 105] {
        let ops = assemble(|a| {
            a.cmp(r10d, edx).unwrap();
            match id {
                99 => a.movzx(r9d, word_ptr(rsi - 9)),
                100 => a.mov(r9d, dword_ptr(rsi - 9)),
                101 => a.mov(r9, qword_ptr(rsi - 9)),
                103 => a.mov(word_ptr(rsi - 9), r8w),
                104 => a.mov(dword_ptr(rsi - 9), r8d),
                105 => a.mov(qword_ptr(rsi - 9), r8),
                _ => unreachable!(),
            }
            .unwrap();
            a.jmp(r11).unwrap();
        });
        let mut tokens = Box::default();
        let (tag, writes) = scalar::prepare(&ops, &mut tokens, 0, ops.len()).unwrap();
        assert_eq!(scalar::count(tag), 2);
        assert_eq!(tokens[1] as u8, id);

        for skew in 0..16 {
            let addr = words.as_mut_ptr() as u64 + 8 + skew;
            cpu.gpr[6] = addr + 9;
            cpu.gpr[8] = 0xa140_7982_4ee0_012f;
            for last in [None, Some(addr), Some(addr - 1)] {
                let expected = if last == Some(addr - 1) { 1 } else { 2 };
                words.fill(0x8bd3_801a_ec72_42fd);
                let mut reference = cpu.clone();
                for op in &ops[..expected] {
                    assert!(matches!(unsafe { exec(&mut reference, op) }, Fx::Done));
                }
                let result = words;
                words.fill(0x8bd3_801a_ec72_42fd);
                let mut actual = cpu.clone();
                let done = unsafe {
                    scalar::run_guarded(
                        &mut actual,
                        ops.as_ptr(),
                        tokens.as_ptr(),
                        tag,
                        writes,
                        last,
                    )
                };
                assert_eq!(done, expected, "selector={id} skew={skew} last={last:?}");
                same(&actual, &reference);
                assert_eq!(words, result);
            }
        }
        // The end of the guest range and a wrapped low address must
        // stop at the memory instruction with the earlier flags intact.
        for bad in [0_u64, 0xffff, (1 << 47) - 7, u64::MAX] {
            cpu.gpr[6] = bad.wrapping_add(9);
            check(&ops, &cpu, 1, &mut words);
        }
    }
}
