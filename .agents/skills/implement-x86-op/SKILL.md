---
name: implement-x86-op
description: Add, promote, or fix x86-64 to ARM64/NEON instruction translation across blood/packages/x86-* (decoder, IR, interpreter, ARM64 JIT, relocatable .aot cache, static Mach-O .aot.o) and factory-catalogs. Use when a binary hits an unimplemented or hot GENERIC_INTERP instruction, a verify-x86 mismatch, or an x86-64 flag/SIMD/MXCSR semantic bug.
---

# Implement or Fix an x86-64 → ARM64 Instruction (`blood/packages/x86-*`)

The `x86-*` Blood packages execute guest x86-64 code across tiers that must agree bit-for-bit
(GPRs, partial registers, RFLAGS incl. `AF`, XMM/YMM upper halves, and `MXCSR`/`FPCR`):

1. **Decoder & IR** (`x86-decode-mini`, `x86-decode-ext`, `x86-ir`, `x86-cpu`).
2. **Interpreter** (`x86-interp`, `x86-x87-sse`, `x86-avx`, `x86-avx512`, `x86-exec`).
3. **ARM64/NEON Live JIT** (`x86-jit`, `x86-jit-exec`, `x86-jit-ext`, `a64-encode`).
4. **Relocatable `.aot` & Static Mach-O `.aot.o`** (`x86-aot-cache`, `aot-format`, `factory-bundle`).

Read [cpu_and_aot_invariants.md](./references/cpu_and_aot_invariants.md) before touching FP/NaN,
`MXCSR`/`FPCR`, AVX narrowing, FMA, stubs, or multi-bank `.aot` codegen!

## Checklist

1. **Inspect current coverage.**
   ```sh
   tools/opsdb.sh explain <mnemonic>
   ```
   *(Note: `tools/opsdb.sh scaffold-op` targeted the archived Rust `crates/` tree and returns an
   honest error when `crates/` is absent.)*
   - Find hot `GENERIC_INTERP` mnemonics in a real run via `AW2_EMU_PROF=2`
     (`out/hitch/emu-prof-<pid>.log`).

2. **Verify exact x86-64 semantics and Apple Silicon invariants.**
   - Cross-check Intel SDM AND real x86-64 hardware via `tools/debug/x86_oracle.py` on Rosetta 2.
   - Check every critical invariant in [cpu_and_aot_invariants.md](./references/cpu_and_aot_invariants.md):
     - **`MXCSR` → `FPCR.FZ`/`RMode`** with strict host `FPCR` save/restore across `host_xfer`/exit.
     - **NEON FMA dual-NaN pinning:** never let LLVM commute `(lhs, m2)` in `vfmaq_f32/64`; pin
       inline `fmla` operand order (`Vd=rhs, Vn=lhs, Vm=m2`) so Generic, FastOp, and JIT match!
     - **VEX.128 vs Legacy SSE & 256→128 narrowing:** VEX.128 zeroes `ymm_hi[dst]` (`ymm_dirty`);
       narrowing ops (`K_VCVT_PD`, `K_VCVT_PH`) must read `ymm_hi[src]` BEFORE clobbering `dst`
       when `dst == src`.
     - **Partial GPR writes, `Cpu::last_bits`, lazy flags (`Cpu::pfv` + `NZCV`), shift-by-0,
       `B_GS`/`B_ADDR32`, unaligned TSO (`ldapr`/`stlr` + `dmb`), W^X (`exec_mem.rs`).**
     - **Hardware feature gating & CPUID honesty:** gate `aes`/`crc` intrinsics on `target_feature`
       with portable iOS fallbacks; never advertise a CPUID feature bit unless all tiers implement it.
     - **Stubs & AOT limits:** keep `FastOp` at **32 bytes**, keep shared stubs inside
       `STUBS_BYTES = 4096` (`static_stubs_with_veneer_fit_with_headroom`), keep static PIC /
       multi-bank `x16` GOT veneer compatibility, and never use eager `.then_some(imm + 1)` on
       unbounded integers!

3. **Implement bottom-up across tiers.**
   - **Decoder & IR:** `x86-decode-mini`, `x86-decode-ext`, `x86-ir`.
   - **Interpreter:** `x86-interp`, `x86-x87-sse`, `x86-avx`, `x86-avx512`, `x86-exec`.
   - **ARM64 JIT:** `x86-jit`, `x86-jit-exec`, `x86-jit-ext`, `a64-encode`.
   - **AOT / Static Mach-O:** `x86-aot-cache`, `aot-format`, `factory-bundle`; regenerate the
     codegen digest via `python3 tools/gen_blood_codegen_hash.py --check` (or `--write`) so stale
     `.aot` caches invalidate automatically.

4. **Update the Ops DB catalog.**
   - Update `blood/packages/factory-catalogs/ops_db_gp.blood` or `ops_db_simd.blood` with honest
     tier metadata.
   - Sync `db/ops_x86_to_arm64.tsv` and verify zero drift:
     ```sh
     tools/opsdb.sh ops-db --sync
     tools/opsdb.sh doctor --repo .
     ```
   - *(Note: `db/isa_coverage.tsv` exhaustive `iced_x86` regeneration is frozen from `legacy-rust`;
     `doctor` validates schema, `ops_db`, and live `x86-jit` `942/942` mnemonics.)*

5. **Prove bit-for-bit parity across all tiers and targets.**
   - Add targeted unit/differential tests covering all operand forms and edge values (`0`, `-0.0`,
     subnormals, `±Inf`, dual `SNaN`/`QNaN`, `i32.MIN`, shift-by-0, unaligned pointers, `VEX.128`
     upper-half zeroing), checking Interpreter == Live JIT == AOT.
   - Run sequential `blood test` from `blood/` with an isolated `BLOOD_DB` (one `packages/<name>`
     per call, separate DB from `blood lint`), plus offline verification (`--oracle` checks Rosetta 2):
     ```sh
     (cd blood && for p in a64-encode x86-cpu x86-decode-mini x86-decode-ext x86-ir x86-interp x86-x87-sse x86-avx x86-jit x86-jit-exec x86-jit-ext x86-aot-cache x86-verify; do
       blood --db /tmp/aspf-x86-test test "packages/$p" || exit 1
     done)
     for g in tools/gen_*.py; do python3 "$g" --check; done
     tools/opsdb.sh verify-x86 /path/to/target.dll --trials 4 --oracle --oracle-sample 64
     scripts/build_port_runner.sh --release --db /tmp/aspf-runner-db -o out/port-runner
     ```
   - Live sanity checks: `AW2_EMU_VERIFY=1` and `PORT_AOT_VERIFY=1`.

6. **Commit cleanly.**
   - Commit `x86-*`, tests, `factory-catalogs`, `codegen_digest`, and `db/ops_x86_to_arm64.tsv`
     together: `x86: lower <mnemonic/family> in ARM64 JIT`.
