# Memory exchange ordering on AArch64

Run `herd7 -model aarch64.cat *.litmus` here with herdtools7 7.59.
Both observations should be `Never`. In the first test, each thread writes
its own location with a swap and then reads the other location. The second
test puts a swap on a private word between an ordinary store and an
ordinary load. It checks the full fence that x86 memory XCHG provides
even to surrounding accesses at different addresses.

The Arm model's [barrier-ordered-before rules](https://github.com/herd/herdtools7/blob/7.59/herd/libdir/aarch64hwreqs.cat#L128-L138)
order earlier memory operations before a release write. For an atomic
operation with both acquire and release, they also order the write before
later memory operations. [SWPAL](https://support.arm.com/documentation/ddi0602/2022-06/Base-Instructions/SWP--SWPA--SWPAL--SWPL--Swap-word-or-doubleword-in-memory-)
always writes and must return the old value to a real register to acquire.
The translator retains the fence on the split-lock path, which uses
ordinary loads and stores. A failed compare-exchange may have no write.

As negative controls, change both swaps in a temporary copy to `SWPL`,
or change both result registers from `W3` to `WZR`. Both tests should
then report `Sometimes`. The Rust test
`litmus_sb_mfence_and_xchg_interp_jit_aot` exercises the guest instructions
with real concurrent threads, including signed-code-style AOT emission.
