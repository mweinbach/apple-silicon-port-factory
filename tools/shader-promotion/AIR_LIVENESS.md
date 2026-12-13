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
checks branch, successor and phi counts against `branch_sites.py`. By default, only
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

## Include the helper calls

```sh
python3 -B tools/shader-promotion/air_liveness.py example.ll \
  --entry port_compute --reachable --details > calls.json
```

For a library with multiple labelled entries, replace `--entry port_compute`
with `--module-list`. Each module has an independent call graph, even
when two modules share a helper name.

Use `--reachable` when comparing a shader before and after extracting
helpers. Each definition reached by a direct call gets the same analysis
and independent control-flow checks as the entry. Uncalled definitions
stay out of the report. The `helpers` map excludes the entry. Value IDs
are local to each function. The tool lists calls to declarations, including
intrinsics, under `external_calls` with static site counts. No function
body is available for those targets.

For each function, compare its local peak with the `across_words`
at a particular call plus the callee's peak along that call path. Keep
the largest of these alternatives. The `call_path` report gives that
sum for the entry, the contributing call sites and the function with
the terminal local peak. A local peak wins a tie, then the first call in
instruction order. Reachable recursion makes this analysis fail.

This comparison helps identify work that moved out of the entry. It
can count an argument and its caller's surviving value separately.
It cannot account for register sharing, spills, rematerialization,
inlining or scheduling in the device compiler. Check GPU time and
resource use on the target device before making a performance decision.

## Find what triggers a branch

Use the same listing to see which instructions supply branch conditions
and which functions still contain control flow.

```sh
python3 -B tools/shader-promotion/air_branches.py example.ll \
  --entry port_fragment > branches.json
```

The report separates the requested entry, functions reachable through
direct calls, and the whole module. Each scope counts each included
definition once. The function list preserves the original symbols.
The tool rejects indirect calls and checks the entry and module totals
against [the independent text counter](README.md#inspect-static-branch-counts).

* `integer_operations` separates arithmetic, bitwise operations, shifts,
  comparisons and integer conversions by width. For example, `icmp.i64`
  compares two 64-bit integers, `icmp.ptr` compares pointers and
  `zext.i32.i64` widens an integer. A vector add such as `add.v4i32`
  counts once. Loads, address formation with `getelementptr`, casts
  between pointers and integers, and calls remain in `operations`.
  A wider type can require different instructions on the GPU. These
  counts do not predict instruction scheduling or execution time.
* `conditions` classifies the immediate operand of every conditional
  branch. For example, `icmp.pointer_null` compares a pointer to null.
  An `and` that combines several tests counts once as `and`. A call
  result appears under its callee name. One result can feed several
  branches. Compare `conditions` with `calls` before attributing costs.
* `repeated_condition_sites` counts users after the first conditional
  branch testing the same nonconstant SSA value in a function. It
  makes no assumption about the order of execution. Different values
  can also represent the same computation.
* `select_conditions` groups each `select` by its immediate predicate.
  One vector select counts once. `select_fanout` maps a number of
  select users to the number of nonconstant SSA predicates with that
  many users. For example, `{"1": 2, "18": 1}` represents twenty selects
  using three predicates. The fanout histogram excludes constants.
  The report groups uses inside each function before adding the results.
* `select_with_branch_predicate` counts selects whose exact nonconstant
  condition also feeds a branch in that function, in either order.
  `select_on_cycle` counts selects in blocks that can reach themselves.
  These two counts can overlap. Sharing a condition does not imply that
  computing the condition is repeated or that either operand is safe
  to evaluate speculatively.
* `jumps_to_join` counts unconditional branches to blocks with at least
  two distinct predecessors. `jumps_to_phi_join` counts the subset
  whose destination starts with a phi. Neither measurement proves a
  jump can be removed.
* `br_on_cycle` and `switch_on_cycle` count instructions in blocks that
  can reach themselves along a nonempty control-flow path in the same
  function. An exit test can belong to a cycle. A helper called inside
  the loop can contain no cycles of its own.

The analysis checks static instructions. It cannot decide which
conditions are uniform, determine lane activity, or predict the number
of iterations. Keep the exact listings and compare actual GPU results
before choosing a lowering.

### Keep a preflight kernel separate from the fragment

For a library with several entry points, save the entire output from
`metal-objdump --metallib --disassemble`. Use the following command
when it contains a `MODULE_LIST` section.

```sh
python3 -B tools/shader-promotion/air_branches.py checked.ll.gz \
    --module-list > checked.json
```

This mode accepts labelled modules in ascending offset order. Each
label must match the source filename and an entry definition. The tool
checks every module independently, including helpers that reuse names
from other modules. A malformed second module fails the whole command.
The outer digest covers the full uncompressed listing. Each module
digest starts with its offset label and ends just before the next one
or at the end of the listing.

Keep the results grouped by entry point. A preflight can run once
per draw while a fragment can run for many samples. Adding their
static totals cannot estimate cost. Time the combined work and a full
fallback with the same inputs. The single-module `--entry` mode still
rejects concatenated modules.
