# Inspecting live values in Metal AIR

A branch count does not tell you how many intermediate results must
survive until their last use. Use this optional tool to locate peaks in a
saved entry function and to find values a caller needs after a helper
returns. This diagnostic never loads a game, builds a shader, or changes
selection policy. The compiler, kits, and playback have no dependency on it.

Run `xcrun metal-objdump --metallib --disassemble example.metallib > example.ll`
on a trusted library. Use a current Python 3 environment with
[`llvmlite.binding`](https://llvmlite.readthedocs.io/en/stable/user-guide/binding/index.html)
that accepts the emitted LLVM dialect. The command also accepts gzip.
Use the symbol after `define`, which can differ from a host-visible name.

```sh
python3 -B tools/shader-promotion/air_liveness.py example.ll \
    --entry port_fragment --details > lifetime.json
```

The tool includes the SHA-256 of the full uncompressed text. Keep the
original shader, root signature, pipeline, compiler options, metallib
digest, disassembly and tool versions alongside that digest. A
disassembly hash alone cannot identify which pipeline ran.

## Reading the report

The parser accepts one 64-bit AIR module, verifies it with LLVM, and
checks branch, successor and phi counts against `branch_sites.py`. Only
the named entry is analyzed. Calls use their operands and define their
result in the caller. Callee bodies have separate lifetimes.

A value is live before an instruction if some path can use its current
definition from that point. The analysis starts from the uses and
propagates through all successors to a fixed point, including loop
backedges. Each [phi input](https://llvm.org/docs/LangRef.html#phi-instruction)
belongs only to its incoming edge. Phi definitions at a join take effect
together. These rules keep mutually exclusive definitions on separate
paths while accounting for the inputs a branch can still choose.

* `peak_values` is the largest number of live arguments and SSA results
  just before any non-phi instruction. Constants, globals and memory
  contents are excluded. An allocation contributes its pointer only.
* `peak_words` counts live values by width at each such point. A float or
  narrower scalar counts as one word, a 64-bit scalar as two, and a pointer
  uses the width from the data layout. Vectors, arrays and structures
  contribute all component words without aggregate padding. A vector
  counts in full until the last use even when only one component remains
  useful. Peaks in words and values may occur at different instructions.
* `across_words` counts values live both before and after a call. It
  excludes the return value and arguments whose last use is the call.
  `max_across_call_words` includes AIR and LLVM intrinsics. The separate
  `max_across_helper_words` excludes symbols prefixed by `air.` or `llvm.`.
* Block indices start at zero. Instruction numbers start at one and
  include phis in function order. With `--details`, IDs start at one
  with the arguments, then non-void results in definition order. The
  `values` table maps those IDs to defining instructions. Arguments use
  instruction zero. Printed LLVM temporary names have a different numbering
  scheme.

These figures describe the input to device compilation. The Metal driver
can rematerialize values, scalarize vectors, allocate stack memory, merge
instructions or change their order. The report does not measure physical
registers, spills, GPU occupancy or time. Compare candidates with original
readbacks and paired GPU measurements under the
[performance protocol](README.md) before considering a change.
