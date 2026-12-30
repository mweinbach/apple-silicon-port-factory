# Agent & Swarm Model Routing

This repository's agent-history audit (Dec 23–30, 766 Blood-era sessions) found that
`69,378 / 69,378` planner responses ran on the heaviest `xhigh` tier (`634M` input,
`18.5B` cache-read, `164M` output tokens). The background swarm monitor (`@monitor`)
alone accounted for `15,372` steps (`21.6M` input, `1.23B` cache-read — `6.7%` of all
cache reads).

Use the smallest model / reasoning tier that fits the task whenever spawning subagents
or swarm workers:

| Tier | Recommended model / effort | Use for |
|---|---|---|
| **Light** | `flash_lite` or `flash` (`low`) | Swarm monitors (`@monitor`), status/CI pollers, log-tail checks, formatting/TSV/hygiene fixes, single-file docs edits, mechanical search/grep scouts |
| **Standard** | Default (`medium`) or `flash` | Focused read-only codebase research, routine Win32 API implementations, straightforward unit tests, generator refreshes (`tools/gen_*.py`), small scoped reviews |
| **Heavy** | `pro` / `inherit` (`high`) | Cross-package refactors, D3D12/Vulkan/Metal 4 implementation, shader lowering, `.aot` / JIT edits, thorough pre-merge code review |
| **Deep** | `xhigh` (only when needed) | Multi-package architecture decisions, x86-64/NaN/MXCSR translation bugs, concurrency/deadlock root-cause analysis, release bring-up triage |

## Rules of thumb

1. **Always pass an explicit `model` when spawning a swarm monitor or mechanical worker.**
   Leaving `model` unset inherits the coordinator's heaviest tier for every heartbeat.
2. **Don't spawn a heavy worker just to verify a build or wait on a command.**
   Wait on background-task notifications instead of polling in a loop, and use a
   `flash`/`flash_lite` worker if a dedicated log watcher is required.
3. **Keep `port-runner` work scoped before invoking deep models.**
   When a change only touches pure config/CLI/limits/docs or a single leaf package, run
   the narrow leaf test (and avoid triggering the `46.8 GiB` `port-runner` build) on a
   standard-tier worker.
4. **Harness-level defaults live outside this repo.**
   Your agent harness (for example T3 Code / Antigravity swarm defaults) controls the
   default model attached to built-in `@monitor` workers when no `model` is passed. Set
   the monitor's model to `flash_lite`/`flash` (or `low` effort) in your harness config
   or pass `model: "flash_lite"` when adding the monitor to a swarm.
