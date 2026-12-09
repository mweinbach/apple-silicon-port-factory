//! Optional static ARM64 interpreter for a certified prefix of a decoded block.
//!
//! No executable memory is allocated. The per-thread side table contains u16
//! tokens, never addresses. Its lifetime is that of the decoded arena. A valid
//! count is published only with the ordinary block-chain stamp.

use super::*;
use crate::emu::{block_cache::zeroed_slice, Cpu, BLK_MAX_INSNS};

pub(in crate::emu) const MODE_BIT: u64 = 1 << 15;
const MIN_RUN: usize = 3;

#[cfg(test)]
std::thread_local! {
    pub(in crate::emu) static FORCE: core::cell::Cell<Option<bool>> = const { core::cell::Cell::new(None) };
    pub(in crate::emu) static EXECUTED: core::cell::Cell<u64> = const { core::cell::Cell::new(0) };
}

pub(in crate::emu) fn enabled() -> bool {
    #[cfg(test)]
    if let Some(on) = FORCE.with(|f| f.get()) {
        return on;
    }
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| port_manifest::knobs::get_bool("PORT_INTERP_ARM64"))
}

/// Token bits 0..3 are the destination, 4..7 the source, 8..12 one of
/// four groups of six routines (RR32, RR64, RI32, RI64).
fn encode(ops: &[FastOp], out: &mut [u16; BLK_MAX_INSNS]) -> (u8, u16) {
    let mut writes = 0u16;
    let mut dirty = false;
    let mut safe = (0, 0);
    for (i, op) in ops.iter().enumerate() {
        if !matches!(op.w, 32 | 64) || op.r0 >= 16 || op.r0 == 4 {
            break;
        }
        let imm = match op.kind {
            K_ALU_RR | K_MOV_RR | K_CMPJ_RR if op.r1 < 16 => false,
            K_ALU_RI | K_MOV_RI | K_CMPJ_RI => true,
            _ => break,
        };
        let handler = if matches!(op.kind, K_MOV_RR | K_MOV_RI) {
            5
        } else {
            let sub = op.x & 63;
            if sub > A_TEST {
                break; // ADC, SBB and any unrecognized operation read state.
            }
            // This op replaces all arithmetic flags unconditionally. Run it
            // in Rust unless a later such operation makes its flags dead too.
            safe = (i as u8, writes);
            if sub >= A_CMP || matches!(op.kind, K_CMPJ_RR | K_CMPJ_RI) {
                break;
            }
            dirty = true;
            sub
        };
        // Always leave one real instruction to the main loop. It owns the
        // terminator, the last-IP record, fault delivery and budget exits.
        if i + 1 == ops.len() {
            break;
        }
        let id = handler + 6 * u8::from(op.w == 64) + 12 * u8::from(imm);
        out[i] = (u16::from(id) << 8) | (u16::from(op.r1 & 15) << 4) | u16::from(op.r0);
        writes |= 1 << op.r0;
        if !dirty && ops[i + 1].kind != K_GENERIC {
            safe = ((i + 1) as u8, writes);
        }
    }
    if usize::from(safe.0) >= MIN_RUN {
        safe
    } else {
        (0, 0)
    }
}

pub(in crate::emu) fn prepare(
    arena: &[FastOp],
    tokens: &mut Box<[u16]>,
    off: usize,
    len: usize,
) -> (u8, u16) {
    if len <= MIN_RUN {
        return (0, 0);
    }
    let mut buf = [0; BLK_MAX_INSNS];
    let (count, writes) = encode(&arena[off..off + len], &mut buf);
    if count != 0 {
        if tokens.is_empty() {
            // SAFETY: any bit pattern is valid for u16. Allocate only after a
            // qualifying interpreter block, never for pure JIT or AOT workers.
            *tokens = unsafe { zeroed_slice(arena.len()) };
        }
        let n = usize::from(count);
        tokens[off..off + n].copy_from_slice(&buf[..n]);
    }
    (count, writes)
}

// Each row occupies exactly four fixed-width A64 instructions. An operation
// on W registers zero-extends the result before the full guest-register store.
macro_rules! row {
    ($load:literal, $op:literal, $width:literal) => {
        concat!(
            $load,
            "\n",
            $op,
            " {rhs:",
            $width,
            "}, {lhs:",
            $width,
            "}, {rhs:",
            $width,
            "}\n",
            "str {rhs}, [{gpr}, {dst}, lsl #3]\n",
            "b 4f\n"
        )
    };
}

macro_rules! group {
    ($load:literal, $width:literal) => {
        concat!(
            row!($load, "add", $width),
            row!($load, "sub", $width),
            row!($load, "and", $width),
            row!($load, "orr", $width),
            row!($load, "eor", $width),
            $load,
            "\n", // MOV r32,r32 still zero-extends the high half.
            "mov {rhs:",
            $width,
            "}, {rhs:",
            $width,
            "}\n",
            "str {rhs}, [{gpr}, {dst}, lsl #3]\n",
            "b 4f\n"
        )
    };
}

const _: () = {
    assert!(core::mem::size_of::<FastOp>() == 32 && core::mem::offset_of!(FastOp, imm) == 16);
    assert!(
        A_ADD == 0
            && A_SUB == 1
            && A_AND == 2
            && A_OR == 3
            && A_XOR == 4
            && A_CMP == 5
            && A_TEST == 6
    );
    assert!(W_LAST[2] == 64 && W_LAST[4] == 64);
};

/// # Safety
/// The pointers must address the same nonempty, stamped prefix produced by
/// `prepare`. The caller must have budget for its following Rust instruction.
#[inline(never)]
pub(in crate::emu) unsafe fn run(
    cpu: &mut Cpu,
    ops: *const FastOp,
    tokens: *const u16,
    count: u8,
    writes: u16,
) {
    debug_assert!((MIN_RUN..BLK_MAX_INSNS).contains(&usize::from(count)));
    debug_assert!(
        unsafe { core::slice::from_raw_parts(tokens, count as usize) }
            .iter()
            .all(|v| v >> 8 < 24)
    );
    // No guest address is ever dereferenced here. The register indices are
    // masked to 0..15, and the dispatch offset selects only a local row.
    // SAFETY: the stamped streams contain count tokens and matching FastOps.
    unsafe {
        core::arch::asm!(
            "adr {base}, 3f",
            "2:",
            "ldrh {token:w}, [{stream}], #2",
            "and {dst:w}, {token:w}, #15",
            "ubfx {src:w}, {token:w}, #4, #4",
            "ubfx {target}, {token}, #8, #5",
            "add {target}, {base}, {target}, lsl #4",
            "ldr {lhs}, [{gpr}, {dst}, lsl #3]",
            "br {target}",
            "3:",
            group!("ldr {rhs}, [{gpr}, {src}, lsl #3]", "w"),
            group!("ldr {rhs}, [{gpr}, {src}, lsl #3]", "x"),
            group!("ldr {rhs:w}, [{imm}]", "w"),
            group!("ldr {rhs}, [{imm}]", "x"),
            // Keep even a corrupt selector inside this function. These reserved
            // rows are unreachable from the encoder and cannot fall into data.
            ".rept 32",
            "brk #0",
            ".endr",
            "4:",
            "add {imm}, {imm}, #32",
            "subs {left:w}, {left:w}, #1",
            "b.ne 2b",
            gpr = in(reg) cpu.gpr.as_mut_ptr(),
            stream = inout(reg) tokens => _,
            imm = inout(reg) core::ptr::addr_of!((*ops).imm) => _,
            left = inout(reg) u32::from(count) => _,
            token = out(reg) _, dst = out(reg) _, src = out(reg) _,
            lhs = out(reg) _, rhs = out(reg) _, target = out(reg) _, base = out(reg) _,
            options(nostack),
        );
    }
    if cpu.jx.lb_on != 0 {
        let mut mask = writes;
        while mask != 0 {
            cpu.last_bits[mask.trailing_zeros() as usize] = 64;
            mask &= mask - 1;
        }
    }
    #[cfg(test)]
    EXECUTED.with(|n| n.set(n.get() + u64::from(count)));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arm64_interpreter_all_handlers_match_fast_ops() {
        let mut seed = 0xb724_390f_560d_ef17u64;
        let mut next = || {
            seed ^= seed >> 11;
            seed ^= seed << 7;
            seed ^= seed >> 4;
            seed
        };
        let mut seen = 0u32;
        for trial in 0..4096 {
            let mut input = Cpu::new_zeroed();
            input.gpr = core::array::from_fn(|_| next());
            input.last_bits = core::array::from_fn(|_| if next() & 1 != 0 { 8 } else { 16 });
            input.jx.lb_on = (trial & 1) as u8;
            input.cf = true;
            input.df = true;
            input.pfv = 0xf1;
            let mut scalar = input.clone();
            let mut ops = [FastOp::default(); BLK_MAX_INSNS];
            let count = 3 + (next() as usize % (BLK_MAX_INSNS - 3));
            for op in &mut ops[..count] {
                op.w = if next() & 1 == 0 { 32 } else { 64 };
                op.kind = [K_MOV_RR, K_MOV_RI, K_ALU_RR, K_ALU_RI][(next() & 3) as usize];
                op.x = (next() % 5) as u8;
                op.r0 = (next() % 16) as u8;
                if op.r0 == 4 {
                    op.r0 = 0;
                }
                op.r1 = (next() % 16) as u8;
                op.imm = next() & W_MASK[(op.w >> 4) as usize];
            }
            ops[count] = FastOp {
                kind: K_ALU_RR,
                w: 64,
                x: A_CMP,
                r0: 1,
                r1: 9,
                ..Default::default()
            };
            let mut tokens = [0; BLK_MAX_INSNS];
            let (n, writes) = encode(&ops[..=count], &mut tokens);
            assert_eq!(n as usize, count);
            for t in &tokens[..count] {
                seen |= 1 << (t >> 8);
            }
            unsafe {
                run(&mut input, ops.as_ptr(), tokens.as_ptr(), n, writes);
                exec(&mut input, &ops[count]);
                for op in &ops[..=count] {
                    exec(&mut scalar, op);
                }
            }
            assert_eq!(input.gpr, scalar.gpr, "registers trial={trial}");
            assert_eq!(input.last_bits, scalar.last_bits, "widths trial={trial}");
            let flags = |c: &Cpu| (c.cf, c.pfv, c.zf, c.of, c.sf, c.df);
            assert_eq!(flags(&input), flags(&scalar));
        }
        assert_eq!(seen, (1 << 24) - 1);
    }

    #[test]
    fn arm64_interpreter_requires_a_total_flag_overwrite() {
        let add = FastOp {
            kind: K_ALU_RR,
            w: 64,
            x: A_ADD,
            ..Default::default()
        };
        let mut ops = [add; 6];
        for fence in [
            FastOp { x: A_ADC, ..add },
            FastOp { x: A_SBB, ..add },
            FastOp {
                kind: K_MOV_RM,
                ..add
            },
            FastOp {
                kind: K_MOV_MR,
                ..add
            },
            FastOp {
                kind: K_GENERIC,
                ..add
            },
            FastOp {
                kind: K_CALL_R,
                ..add
            },
            FastOp {
                kind: K_INC_R,
                ..add
            },
            FastOp { w: 16, ..add },
            FastOp { r0: 4, ..add },
            FastOp { r1: 17, ..add },
        ] {
            ops[3] = fence;
            assert_eq!(encode(&ops, &mut [0; BLK_MAX_INSNS]), (0, 0));
        }
        ops.fill(FastOp {
            kind: K_MOV_RR,
            ..add
        });
        ops[5].kind = K_GENERIC;
        // The Rust loop must itself perform the last move and yield at K_GENERIC.
        assert_eq!(encode(&ops, &mut [0; BLK_MAX_INSNS]), (4, 1));
    }
}
