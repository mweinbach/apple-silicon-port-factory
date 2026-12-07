//! A fixed ARM64 path for records containing stores and load/store pairs
//! of different widths. Inputs and outputs can advance by different
//! strides. Each access needs a constant alignment class. Never merge stores or move a load before
//! the preceding store, including when a field points into a later record.
//!
//! Each column has a bounded selector, a destination, and either a value
//! or a source pointer. Aligned accesses are LDAR/STLR of the original
//! width. Unaligned accesses use the same fences as mem::load_acq and
//! mem::store_rel. No executable data or guest-selected branch addresses.

use super::{Bound, MAX_MOVES};
use core::arch::asm;

const END: u64 = 24;

#[repr(C)]
struct Packet {
    stride: u64,
    // Source or value, destination, and a small integer selector.
    fields: [[u64; 3]; MAX_MOVES],
    source_stride: u64,
}

const _: () = assert!(MAX_MOVES == 8 && core::mem::size_of::<Packet>() == 208);

impl Packet {
    fn prepare(ops: &[Bound]) -> Option<Self> {
        let stride = ops.first()?.target.stride;
        let mut packet = Self {
            stride,
            fields: [[0, 0, END]; MAX_MOVES],
            source_stride: ops
                .iter()
                .filter_map(|b| b.source)
                .find(|s| s.stride != 0)
                .map_or(0, |s| s.stride),
        };
        for (i, op) in ops.iter().enumerate() {
            let mask = u64::from(op.bits / 8 - 1);
            if stride & mask != 0 || op.target.stride != stride {
                return None;
            }
            let dst = op.target.first;
            let width = u64::from(op.bits.trailing_zeros() - 3);
            let mis = u64::from(dst & mask != 0);
            let (src, code) = if let Some(from) = op.source {
                if from.stride == packet.source_stride && from.stride & mask == 0 {
                    let unaligned = u64::from(from.first & mask != 0);
                    (from.first, 8 + width + 4 * unaligned + 8 * mis)
                } else if from.stride == 0 && (from.first | dst) & mask == 0 {
                    // A fixed address is still loaded once per record. It
                    // may have been changed by a preceding store.
                    (from.first, 25 + width)
                } else {
                    return None;
                }
            } else {
                (op.value, width + 4 * mis)
            };
            *packet.fields.get_mut(i)? = [src, dst, code];
        }
        Some(packet)
    }
}

// Generate 32-byte rows in the host text section. Padding and reserved
// selectors trap. A fixed-size column and the five-bit AND below bound
// every indirect branch even if a selector were corrupted.
macro_rules! row {
    ($($arg:expr),*) => {
        concat!("50:\n", $($arg,)* "\n.rept (32 - (. - 50b)) / 4\nbrk #0\n.endr\n")
    };
}
macro_rules! fill {
    ($dst:literal, $src:literal, $next:literal,
     $b:literal, $h:literal, $w:literal, $x:literal) => {
        concat!(
            row!($b, " w", $src, ", [x", $dst, "]\nadd x", $dst, ", x", $dst, ", x27\n", $next),
            row!($h, " w", $src, ", [x", $dst, "]\nadd x", $dst, ", x", $dst, ", x27\n", $next),
            row!($w, " w", $src, ", [x", $dst, "]\nadd x", $dst, ", x", $dst, ", x27\n", $next),
            row!($x, " x", $src, ", [x", $dst, "]\nadd x", $dst, ", x", $dst, ", x27\n", $next),
        )
    };
}
macro_rules! copy {
    ($dst:literal, $src:literal, $next:literal, $load:literal, $fence:literal, $store:literal) => {
        row!(
            $load,
            ", [x",
            $src,
            "]\n",
            $fence,
            $store,
            ", [x",
            $dst,
            "]\n",
            "add x",
            $src,
            ", x",
            $src,
            ", x26, lsr #16\nadd x",
            $dst,
            ", x",
            $dst,
            ", x27\n",
            $next
        )
    };
}
macro_rules! fixed {
    ($dst:literal, $src:literal, $next:literal, $load:literal, $store:literal) => {
        row!(
            $load, ", [x", $src, "]\n", $store, ", [x", $dst, "]\n", "add x", $dst, ", x", $dst,
            ", x27\n", $next
        )
    };
}
macro_rules! column {
    ($label:literal, $dst:literal, $src:literal, $next:literal) => {
        concat!(
            $label,
            ":\n",
            fill!($dst, $src, $next, "stlrb", "stlrh", "stlr", "stlr"),
            fill!(
                $dst,
                $src,
                $next,
                "stlrb",
                "dmb ish\nstrh",
                "dmb ish\nstr",
                "dmb ish\nstr"
            ),
            copy!($dst, $src, $next, "ldarb w28", "", "stlrb w28"),
            copy!($dst, $src, $next, "ldarh w28", "", "stlrh w28"),
            copy!($dst, $src, $next, "ldar w28", "", "stlr w28"),
            copy!($dst, $src, $next, "ldar x28", "", "stlr x28"),
            copy!($dst, $src, $next, "ldarb w28", "", "stlrb w28"),
            copy!($dst, $src, $next, "ldrh w28", "dmb ishld\n", "stlrh w28"),
            copy!($dst, $src, $next, "ldr w28", "dmb ishld\n", "stlr w28"),
            copy!($dst, $src, $next, "ldr x28", "dmb ishld\n", "stlr x28"),
            copy!($dst, $src, $next, "ldarb w28", "", "stlrb w28"),
            copy!($dst, $src, $next, "ldarh w28", "dmb ish\n", "strh w28"),
            copy!($dst, $src, $next, "ldar w28", "dmb ish\n", "str w28"),
            copy!($dst, $src, $next, "ldar x28", "dmb ish\n", "str x28"),
            copy!($dst, $src, $next, "ldarb w28", "", "stlrb w28"),
            copy!(
                $dst,
                $src,
                $next,
                "ldrh w28",
                "dmb ishld\ndmb ish\n",
                "strh w28"
            ),
            copy!(
                $dst,
                $src,
                $next,
                "ldr w28",
                "dmb ishld\ndmb ish\n",
                "str w28"
            ),
            copy!(
                $dst,
                $src,
                $next,
                "ldr x28",
                "dmb ishld\ndmb ish\n",
                "str x28"
            ),
            row!("b 40f"),
            fixed!($dst, $src, $next, "ldarb w28", "stlrb w28"),
            fixed!($dst, $src, $next, "ldarh w28", "stlrh w28"),
            fixed!($dst, $src, $next, "ldar w28", "stlr w28"),
            fixed!($dst, $src, $next, "ldar x28", "stlr x28"),
            ".rept 24\nbrk #0\n.endr\n",
            ".if (. - ",
            $label,
            "b) != 1024\n.error \"wrong field column length\"\n.endif\n",
        )
    };
}
macro_rules! bind {
    ($id:literal, $dst:literal, $src:literal, $label:literal) => {
        concat!(
            "ldp x",
            $src,
            ", x",
            $dst,
            ", [x28, #(8 + 24 * ",
            $id,
            ")]\n",
            "ldrb w",
            $id,
            ", [x28, #(24 + 24 * ",
            $id,
            ")]\n",
            "and w",
            $id,
            ", w",
            $id,
            ", #31\n",
            "adr x27, ",
            $label,
            "f\n",
            "add x",
            $id,
            ", x27, x",
            $id,
            ", lsl #5\n",
        )
    };
}

/// # Safety
/// The caller has checked every range for all n trips. Sources and
/// targets may overlap each other but must not overlap the host stack.
#[inline(never)]
pub(super) unsafe fn repeat(ops: &[Bound], n: u32) -> bool {
    let Some(packet) = Packet::prepare(ops) else {
        return false;
    };
    if n == 0 {
        return true;
    }
    // The low 16 bits count down to zero without borrowing from the
    // advancing source stride. The stride itself was bounded by span().
    if n > u32::from(u16::MAX) || packet.source_stride > u64::MAX >> 16 {
        return false;
    }
    let control = (packet.source_stride << 16) | u64::from(n);
    // x0..7 local row addresses, x8..15 destinations, x16..17 and
    // x20..25 sources or values, x26 control, x27 destination stride, x28 scratch.
    unsafe {
        asm!(
            bind!("0", "8", "16", "30"), bind!("1", "9", "17", "31"),
            bind!("2", "10", "20", "32"), bind!("3", "11", "21", "33"),
            bind!("4", "12", "22", "34"), bind!("5", "13", "23", "35"),
            bind!("6", "14", "24", "36"), bind!("7", "15", "25", "37"),
            "ldr x27, [x28]",
            "br x0",
            column!("30", "8", "16", "br x1"),
            column!("31", "9", "17", "br x2"),
            column!("32", "10", "20", "br x3"),
            column!("33", "11", "21", "br x4"),
            column!("34", "12", "22", "br x5"),
            column!("35", "13", "23", "br x6"),
            column!("36", "14", "24", "br x7"),
            column!("37", "15", "25", "b 40f"),
            "40:",
            "sub x26, x26, #1",
            "tst w26, #0xffff",
            "b.eq 41f",
            "br x0",
            "41:",
            inout("x26") control => _,
            inout("x28") &packet => _,
            out("x0") _, out("x1") _, out("x2") _, out("x3") _,
            out("x4") _, out("x5") _, out("x6") _, out("x7") _,
            out("x8") _, out("x9") _, out("x10") _, out("x11") _,
            out("x12") _, out("x13") _, out("x14") _, out("x15") _,
            out("x16") _, out("x17") _, out("x20") _, out("x21") _,
            out("x22") _, out("x23") _, out("x24") _, out("x25") _, out("x27") _,
            options(nostack),
        );
    }
    true
}

#[cfg(test)]
mod tests {
    use super::super::Range;
    use super::*;

    #[test]
    fn every_field_in_every_column_matches_ordered_memory_and_preserves_neighbors() {
        // A record may read from a previous store, including a previous
        // trip. All widths, constant values and alignment classes occur
        // in every column, with every possible first inactive column.
        let mut data = vec![0u8; 2048];
        let base = (data.as_mut_ptr() as u64 + 7) & !7;
        let mut seen = [0u32; 8];
        for len in 1..=8 {
            for seed in 0..24 {
                for (i, v) in data.iter_mut().enumerate() {
                    *v = (i * 73 + seed * 17 + i / 3) as u8;
                }
                let initial = data.clone();
                let mut ops = [Bound::default(); 8];
                for (i, op) in ops.iter_mut().enumerate().take(len) {
                    let key = (seed + 7 * i) % 24;
                    let addr = |j: usize, mis: bool| Range {
                        first: base + 256 + 16 * j as u64 + u64::from(mis),
                        stride: 128,
                    };
                    let source = (key >= 8).then(|| {
                        if i == 0 {
                            addr(7, key & 4 != 0)
                        } else {
                            addr(i - 1, key & 4 != 0)
                        }
                    });
                    *op = Bound {
                        bits: 8 << (key % 4),
                        value: 0x9bad_42cd_eabc_37f1 ^ i as u64,
                        source,
                        target: addr(i, if key < 8 { key & 4 != 0 } else { key & 8 == 0 }),
                    };
                }
                let ops = &ops[..len];
                let packet = Packet::prepare(ops).unwrap();
                for (i, field) in packet.fields.iter().enumerate().take(len) {
                    seen[i] |= 1u32 << field[2];
                }
                let mut reference = ops.to_vec();
                for i in 0..9 {
                    for m in &mut reference {
                        unsafe { m.perform(i, m.bits) };
                    }
                }
                let expected = data.clone();
                data.copy_from_slice(&initial);
                assert!(unsafe { repeat(ops, 9) });
                assert!(data == expected, "fields={len} variant={seed}");
            }
        }
        // Bytes are always naturally aligned, so four duplicate rows
        // (4, 12, 16, 20) are unreachable.
        assert_eq!(seen, [0x00ff_ffff & !0x0011_1010; 8]);
    }

    #[test]
    fn separate_steps_and_reloaded_fixed_sources_match_overlapping_records() {
        let mut data = vec![0u8; 4096];
        let base = (data.as_mut_ptr() as u64 + 7) & !7;
        for fixed in 0..8 {
            for bits in [8, 16, 32, 64] {
                for stride in [8, 16, 48] {
                    for (i, v) in data.iter_mut().enumerate() {
                        *v = (i * 59 + fixed + i / 11) as u8;
                    }
                    let original = data.clone();
                    let ops: [Bound; 8] = core::array::from_fn(|i| Bound {
                        source: Some(Range {
                            first: base + 8 * i as u64 + 128,
                            stride: if fixed == i { 0 } else { stride },
                        }),
                        target: Range {
                            first: base + 8 * i as u64,
                            stride: 64,
                        },
                        value: 0,
                        bits,
                    });
                    let mut reference = ops;
                    for i in 0..51 {
                        for op in &mut reference {
                            unsafe { op.perform(i, op.bits) };
                        }
                    }
                    let expected = data.clone();
                    data.copy_from_slice(&original);
                    assert!(!unsafe { repeat(&ops, 65536) });
                    assert!(unsafe { repeat(&ops, 51) });
                    assert!(
                        data == expected,
                        "fixed={fixed}, width={bits}, stride={stride}"
                    );
                }
            }
        }
    }

    #[test]
    fn dynamic_alignment_or_stride_mismatch_declines_before_access() {
        let mut ops = [Bound {
            source: None,
            target: Range {
                first: 3,
                stride: 24,
            },
            value: 0,
            bits: 64,
        }; 8];
        assert!(Packet::prepare(&ops).is_some());
        ops[5].target.stride = 16;
        assert!(!unsafe { repeat(&ops, 7) });
        ops[5].target.stride = 24;
        ops[2].source = Some(Range {
            first: 0,
            stride: 8,
        });
        ops[4].source = Some(Range {
            first: 8,
            stride: 16,
        });
        assert!(!unsafe { repeat(&ops, 7) });
        ops[4].source = None;
        ops[2].source = None;
        for op in &mut ops {
            op.target.stride = 20;
        }
        assert!(!unsafe { repeat(&ops, 7) });
    }
}
