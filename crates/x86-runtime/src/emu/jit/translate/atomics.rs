//! Bounded runs of same-address locked operations. Every memory update
//! still occurs, including retries and failures. Do not fold a run into
//! one transaction: intermediate values are observable by other threads.

use super::*;
use fast::*;

const TRIPS: u32 = 32;

impl Tr<'_> {
    pub(super) fn batch_atomics(&mut self, end: usize, counter: u8, wide: bool) -> bool {
        if !self.aot
            || !aot_opt_enabled()
            || self.opt & OPT_ATOMIC == 0
            || !hw_range_enabled()
            || lse2_trap_enabled()
            || self.live[0] != 0
        {
            return false;
        }
        if end <= 2 {
            return self.batch_ram_updates(end, counter, wide);
        }
        // LEA desired,[rax + index]; LOCK CMPXCHG [base],desired;
        // MOV rax,desired. The final MOV replaces RAX on both outcomes.
        // The loop countdown replaces every arithmetic flag.
        let [lea, atom, restore] = self.ops[..end] else {
            return false;
        };
        let base = atom.base;
        let desired = atom.r1;
        if atom.kind != K_ATOMIC
            || atom.x != 15
            || atom.w != 64
            || atom.r0 != 0
            || atom.index != RNONE
            || atom.disp != 0
            || self.is_explicit_volatile(1)
            || [base, desired, counter]
                .iter()
                .any(|&r| r == 0 || r == 4 || r >= 16)
            || base == counter
            || base == desired
            || desired == counter
            || lea.kind != K_LEA
            || lea.w != 64
            || lea.r0 != desired
            || !matches!((lea.base, lea.index), (0, r) | (r, 0) if r == counter)
            || lea.x >> 6 != 0
            || lea.disp != 0
            || restore.kind != K_MOV_RR
            || restore.w != 64
            || restore.r0 != 0
            || restore.r1 != desired
        {
            return false;
        }
        self.atomic_window(base, counter, wide, |tr| {
            let addr = g(base);
            let d = g(desired);
            let c = g(counter);
            let top = tr.a.pos;
            tr.a.addsub_rr(true, false, false, d, g(0), c, 0);
            tr.a.casl(64, g(0), d, addr);
            // CASL may fail without a release write. A full barrier
            // orders even that read before the next guest operation.
            tr.a.dmb_ish();
            tr.a.mov_rr(true, g(0), d);
            tr.next_atomic(wide, c, top);
        });
        true
    }

    fn batch_ram_updates(&mut self, end: usize, counter: u8, wide: bool) -> bool {
        let Some((lo, hi)) = self.aot_ram else {
            return false;
        };
        let (atom, tmp) = match &self.ops[..end] {
            [op] if op.x == 0 && op.r1 == counter => (*op, None),
            [mov, op]
                if matches!(op.x, 13 | 14)
                    && mov.kind == K_MOV_RR
                    && mov.w == 64
                    && mov.r0 == op.r1
                    && mov.r1 == counter
                    && op.r1 < 16
                    && ![counter, op.base, 4].contains(&op.r1) =>
            {
                (*op, Some(g(op.r1)))
            }
            _ => return false,
        };
        let base = atom.base;
        if atom.kind != K_ATOMIC
            || atom.w != 64
            || atom.r0 != 0
            || atom.index != RNONE
            || atom.disp != 0
            || base >= 16
            || base == counter
            || base == 4
            || self.is_explicit_volatile(end - 1)
            || hi.saturating_sub(lo) < 8
        {
            return false;
        }

        // Do not speculate even an extra failed comparison on an arbitrary
        // address. The complete word must lie in the keyed private PE range.
        self.a.mov_imm(true, T0, lo as u64);
        self.a.addsub_rr(true, true, false, T0, g(base), T0, 0);
        self.a.mov_imm(true, T1, (hi - lo - 8) as u64);
        self.a.addsub_rr(true, true, true, ZR, T0, T1, 0);
        let outside = self.a.bcond(HI);
        self.atomic_window(base, counter, wide, |tr| match (atom.x, tmp) {
            (13, Some(t)) => tr.dead_exchanges(g(base), g(counter), wide, t),
            _ => tr.predict_additions(g(base), g(counter), wide, tmp),
        });
        self.a.bind(outside);
        true
    }

    fn predict_additions(&mut self, addr: u32, c: u32, wide: bool, tmp: Option<u32>) {
        let src = tmp.unwrap_or(c);
        if let Some(t) = tmp {
            self.a.mov_rr(true, t, c);
        }
        // Seed the expected next word with a real atomic addition.
        // On interference, a failed CAS has committed no addition:
        // take the same LDADDAL once and restart from its old value.
        let seed = self.a.pos;
        self.a.ldaddal(64, src, T0, addr);
        self.a.addsub_rr(true, false, false, T1, T0, src, 0);
        let seeded = self.a.b();
        let top = self.a.pos;
        if let Some(t) = tmp {
            self.a.mov_rr(true, t, c);
        }
        self.a.mov_rr(true, T0, T2);
        self.a.addsub_rr(true, false, false, T1, T0, src, 0);
        self.a.casl(64, T0, T1, addr);
        self.a.addsub_rr(true, true, true, ZR, T0, T2, 0);
        let commit = self.a.bcond(EQ);
        self.a.dmb_ish();
        let retry = self.a.b();
        self.a.patch(retry, seed);
        self.a.bind(seeded);
        self.a.bind(commit);
        self.a.dmb_ish();
        if let Some(t) = tmp {
            self.a.mov_rr(true, t, T0);
        }
        self.a.mov_rr(true, T2, T1);
        self.next_atomic(wide, c, top);
    }

    /// Only MOV tmp,c / XCHG [invariant],tmp / countdown / JNZ qualifies.
    /// No path can read the old tmp or exit before the next MOV. For normal
    /// RAM an exchange with no observable result is an atomic store with
    /// full ordering: its abstract read takes the coherence predecessor at
    /// the store's linearization point. Keep a real read for read access
    /// checks, but never expose that sample as the old exchange value.
    fn dead_exchanges(&mut self, addr: u32, c: u32, wide: bool, tmp: u32) {
        // Start with a full exchange. The final ordinary trip after this
        // window uses SWPAL too, so the live result always comes from an RMW.
        self.a.mov_rr(true, tmp, c);
        self.a.swpal(64, tmp, T0, addr);
        self.a.dmb_ish();
        self.advance_atomic(wide, c);
        let top = self.a.pos;
        self.a.mov_rr(true, tmp, c);
        self.a.ldar(64, T0, addr);
        self.a.stlr(64, tmp, addr);
        self.a.dmb_ish();
        self.next_atomic(wide, c, top);
    }

    /// The block prologue charged one normal trip. Run the extras only
    /// if all can finish. The final ordinary trip publishes flags, widths
    /// and any result that is live outside the loop.
    fn atomic_window(&mut self, base: u8, counter: u8, wide: bool, emit: impl FnOnce(&mut Self)) {
        self.a
            .addsub_ri(wide, true, true, ZR, g(counter), TRIPS, false);
        let short = self.a.bcond(LS);
        self.a
            .mov_imm(true, T0, self.budget_len as u64 * 8 * u64::from(TRIPS));
        self.a.addsub_rr(true, true, true, ZR, XBUD, T0, 0);
        let limited = self.a.bcond(LT);
        self.a
            .logic_ri(true, 0, T1, g(base), enc_logic_imm(7, true).unwrap());
        let unaligned = self.a.cbnz(true, T1);

        self.a.movz(false, T5, TRIPS, 0);
        self.a.dmb_ish();
        emit(self);

        self.a.bind(unaligned);
        self.a.bind(limited);
        self.a.bind(short);
    }

    fn advance_atomic(&mut self, wide: bool, c: u32) {
        self.a
            .add_imm(true, XBUD, XBUD, -(self.budget_len as i64) * 8);
        self.a.add_imm(wide, c, c, -1);
        self.a.add_imm(false, T5, T5, -1);
    }

    fn next_atomic(&mut self, wide: bool, c: u32, top: usize) {
        self.advance_atomic(wide, c);
        let more = self.a.cbnz(false, T5);
        self.a.patch(more, top);
    }
}
