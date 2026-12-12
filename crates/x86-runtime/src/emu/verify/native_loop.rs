//! Check an unlinked register loop against ordinary x86 instructions. A native
//! block may consume several complete trips even with an empty dispatch table.

use super::*;
use crate::emu::apply_guest_mxcsr_hw;
use crate::emu::avx512::{avx512_restore, avx512_snapshot, Avx512State};
use crate::emu::x87::{x87_reset, x87_snapshot};

pub(super) struct Probe<'a> {
    pub(super) insns: &'a [Instruction],
    pub(super) live: [u8; 2],
    pub(super) initial: &'a Cpu,
    pub(super) extended: Avx512State,
    pub(super) sandbox: &'a mut Sandbox,
    pub(super) pe: &'a MappedPe,
    pub(super) factory: &'a mut iced_x86::InstructionInfoFactory,
    pub(super) approx: bool,
    pub(super) strict: bool,
}

/// Every ordinary unlinked exit is at a trip boundary. A linked JIT
/// backedge can re-enter with an empty budget. The entry check refunds
/// that whole trip, or the backedge check refunds only its final branch.
fn complete_trips(cost: i64, used: i64, budget: i64, side: bool, backedge: bool) -> Option<usize> {
    let valid = if side {
        used == budget + if backedge { cost - 1 } else { 0 }
    } else {
        used >= cost && used <= budget && used % cost == 0
    };
    valid.then_some((used / cost) as usize)
}

impl Probe<'_> {
    /// Only register-only countdowns, checked for implicit and explicit memory
    /// operands before native execution. Compare the entire charged prefix.
    pub(super) fn compare(
        &mut self,
        budget: i64,
        live_jit: bool,
        run: impl FnOnce(&mut Cpu, i64) -> (u64, i64),
    ) -> (DiffResult, usize) {
        let mut got = clone_cpu(self.initial);
        apply_guest_mxcsr_hw(got.jx.mxcsr);
        x87_reset();
        avx512_restore(self.extended);
        // SAFETY: the trial owns the mapped sandbox and its original snapshot.
        unsafe { self.sandbox.load_snapshot() };
        let (used, side) = match unsafe { run_guarded(|| run(&mut got, budget)) } {
            Ok((EXIT_RIP | EXIT_JMP | EXIT_JCC, used)) => (used, false),
            Ok((EXIT_SIDE, used)) if live_jit => (used, true),
            Ok((exit, _)) => {
                return (
                    DiffResult::Critical("exit", format!("unexpected loop exit {exit}")),
                    0,
                )
            }
            Err((sig, addr)) => {
                return (
                    DiffResult::Critical("fault", format!("sig={sig} addr={addr:#x}")),
                    0,
                )
            }
        };
        let cost = self.insns.len() as i64;
        let backedge = jit::budget_backedge_enabled();
        let Some(count) = complete_trips(cost, used, budget, side, backedge) else {
            return (
                DiffResult::Critical(
                    "budget",
                    format!("cost={cost}, used={used}, budget={budget}, side={side}"),
                ),
                0,
            );
        };
        let native_mem = unsafe { self.sandbox.capture() };
        let native_x87 = x87_snapshot();
        let native_ext = avx512_snapshot();
        let mut want = clone_cpu(self.initial);
        apply_guest_mxcsr_hw(want.jx.mxcsr);
        x87_reset();
        avx512_restore(self.extended);
        unsafe { self.sandbox.load_snapshot() };
        // Only the number of charged instructions comes from native code.
        // Check every edge independently, including the last one. In
        // particular the native side cannot run past the x86 loop exit.
        for ins in self.insns.iter().cycle().take(used as usize) {
            if want.rip != ins.ip() {
                return (
                    DiffResult::Critical(
                        "budget",
                        format!("loop already exited at {:#x}", want.rip),
                    ),
                    0,
                );
            }
            // SAFETY: step_generic_one also checks each access against the sandbox.
            let status =
                unsafe { step_generic_one(&mut want, ins, self.sandbox, self.pe, self.factory) };
            if status != StepStatus::Ok {
                return (
                    DiffResult::Critical("reference", format!("cannot replay {:#x}", ins.ip())),
                    0,
                );
            }
        }
        let mask = if side && backedge {
            // Stopped immediately before JNE. Its condition is live too.
            self.live[0] | self.live[1] | FZ
        } else {
            self.live[usize::from(want.rip != self.initial.rip)]
        };
        let cpu = compare_states(
            &got,
            &want,
            &native_mem,
            unsafe { self.sandbox.slice() },
            mask,
            self.approx,
            self.strict,
        );
        let ext = merge_diff(
            compare_x87_states(&native_x87, &x87_snapshot()),
            compare_avx512_states(&native_ext, &avx512_snapshot()),
        );
        (merge_diff(cpu, ext), count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_partial_excess_and_missing_trips() {
        for used in [i64::MIN, -3, 0, 1, 2, 4, 254, 256, 258, i64::MAX] {
            assert_eq!(complete_trips(3, used, 255, false, true), None);
        }
        assert_eq!(complete_trips(3, 3, 3, false, true), Some(1));
        assert_eq!(complete_trips(3, 255, 255, false, true), Some(85));
        assert_eq!(complete_trips(3, 257, 255, true, true), Some(85));
        assert_eq!(complete_trips(3, 257, 255, true, false), None);
        assert_eq!(complete_trips(3, 255, 255, true, false), Some(85));
        assert_eq!(complete_trips(3, 255, 255, true, true), None);
    }
}
