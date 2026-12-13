# Atomic ordering on AArch64

Run `herd7 -model aarch64.cat *.litmus` here with herdtools7 7.59.
All seven observations should be `Never`. In `exchange-load`, each thread writes
its own location with a swap and then reads the other location. The
`exchange-fence` test puts a swap on a private word between an ordinary store and an
ordinary load. It checks the full fence that x86 memory XCHG provides
even to surrounding accesses at different addresses.

The Arm model's [barrier-ordered-before rules](https://github.com/herd/herdtools7/blob/7.59/herd/libdir/aarch64hwreqs.cat#L128-L138)
order earlier memory operations before a release write. For an atomic
operation with both acquire and release, they also order the write before
later memory operations. [SWPAL](https://support.arm.com/documentation/ddi0602/2022-06/Base-Instructions/SWP--SWPA--SWPAL--SWPL--Swap-word-or-doubleword-in-memory-)
always writes and must return the old value to a real register to acquire.
The translator retains the fence on the split-lock path, which uses
ordinary loads and stores. A failed compare-exchange may have no write.

For negative controls in these two tests, change both swaps in a temporary copy to `SWPL`,
or change both result registers from `W3` to `WZR`. Both tests should
then report `Sometimes`. The Rust test
`litmus_sb_mfence_and_xchg_interp_jit_aot` exercises the guest instructions
with real concurrent threads, including signed-code-style AOT emission.

## Bounded runs on a single aligned word

The five additional tests use 64-bit accesses. The Rust tests in
[ordered/runs.rs](../../src/emu/jit/tests/ordered/runs.rs) exercise the
translator, including aliases, short budgets and contention. The model
tests isolate the ordering and visible values of the native sequences.

- `failed-cas-fence` forces two comparisons to fail on independent words.
  The barriers must still order the ordinary stores before the loads.
  Omitting both barriers on both threads makes the outcome `Sometimes`.
- `add-retry-fence` checks store buffering when a predicted update misses
  and an atomic add retries the guest operation.
- `exchange-store-fence` checks ordering around a load-acquire and
  store-release on a private word when the next guest move kills the old
  exchange result. Both threads retain their full barriers.
- `add-retry-values` puts a returning swap before, between or after two
  increments of the same word. It rejects any combination of observed old
  values and final memory outside those three serial orders. The middle
  order requires a failed comparison and exactly one retry.
- `exchange-store-values` puts a competing swap around three exchanges.
  It checks both live results, the other thread's return and final memory.
  Only the middle guest result is dead. All four serial orders must be
  possible. To check reachability in either value test, replace the negated
  disjunction with one of its clauses and expect `Sometimes`.

These tests address ordinary memory. They do not model device accesses,
guest exceptions or page permissions.
