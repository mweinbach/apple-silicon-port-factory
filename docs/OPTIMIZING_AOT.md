# Optimizing x86-64 translation on Apple Silicon

The Rust translator already emits native AArch64. The goal is to spend fewer instructions per
guest operation, keep cold compilation affordable and retain trustworthy fallback execution.
Measure each change separately. An improvement in prewarm time says nothing about frame time.

## Build plan

1. **AOT generation and multi-block optimization.** Reuse each worker's emission storage.
   Form bounded regions across direct forward jumps, keep all original entry points and use
   register constants and liveness across edges. Record every host-routing assumption. Reject
   unproven edges, preserve instruction budgets and verify optimized code against independently
   decoded guest instructions.
2. **Memory and atomics.** Shorten the common locked-operation path. Preserve ordering, unaligned
   and cross-granule handling, fault reporting, all flags and the accumulator on both outcomes.
   Check the [Intel instruction reference](https://www.intel.com/content/www/us/en/developer/articles/technical/intel-sdm.html)
   and [Arm memory ordering rules](https://developer.arm.com/community/arm-community-blogs/b/architectures-and-processors-blog/posts/memory-access-ordering-part-3---memory-access-ordering-in-the-arm-architecture)
   before changing synchronization.
3. **Guest and host transitions.** Reduce redundant state traffic for plain calls. Exercise
   consecutive calls, floating-point arguments, return values and callbacks. Keep the existing
   slow bridge for calls with additional obligations.
4. **SIMD and AVX.** Select shorter NEON lane permutations where the lane mapping proves
   equivalence. Test every immediate, overlapping sources, legacy high bits and VEX upper clearing.
5. **Indirect branches.** Reduce work on the first cache hit while preserving tags, second-way
   hits, misses, invalidation, the return stack and terminal exits.
6. **Compilation throughput.** Compare identical inputs with one worker and multiple workers.
   Check byte stability, peak code size, warm reload, code attribution and translation rate.
7. **Interpreter.** Prototype a bounded ARM64 kernel for frequent register-only operations in
   JIT-disabled execution. Stop before any unhandled instruction. Keep the Rust interpreter as
   the reference and measure dispatch cost, including the cost of falling back.

## Promotion criteria

Use opt-in code generation with distinct cache identities. Require differential checks of registers,
flags, memory and control flow, relocation and cache replay, deterministic single-worker and parallel
builds, native Apple Silicon measurements and negative controls. Use the same input, timing method,
cache state and translation settings in each pair. Record changes to code bytes, build time and
steady-state execution separately. Keep optimizations experimental when a result is inconclusive
or when only a synthetic workload has been measured. Device-specific claims require a device run.
