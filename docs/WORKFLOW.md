# Local development

Run `./dev help` at the root. The [workspace guide](ARCHITECTURE.md) links
subsystems and the [catalog guide](../db/README.md) lists edit and verification
rules. Blood and compiler options come from [the build guide](../blood/README.md).

## Pick the smallest validation that covers the change

| Goal | Command | What it establishes |
|---|---|---|
| Find a package | `./dev packages kernel32` | Matching packages, dependencies, reverse edges and shard ownership |
| Type-check an edit | `./dev check factory-doctor` | Selected package checks |
| Run a package suite | `./dev test factory-catalogs` | One test invocation with a dedicated test store |
| Lint a package file | `./dev lint packages/factory-catalogs/win32_db.blood` | Diagnostics in the lint profile |
| Build the factory CLI | `./dev build factory` | Release, size optimization, current compiler |
| Validate metadata | `./dev catalogs check` | Provider and schema checks, receipt and doctor |
| Check live exports | `./dev catalogs registry` | Universal runner, live names and ordinals, static receipt comparison |
| Build the universal runner | `./dev build runner` | Native executable and staged domain shards |
| Check the whole workspace | `./dev check` | Full Blood workspace type check |
| Run repository checks | `./dev verify` | Generators, workspace index, export catalog, hygiene and doctor |

Use `./dev test port-runner -k 'runner context roundtrip'` for a focused runner
case. The wrapper builds the native archives before testing. It needs an Apple
Silicon host with enough memory for the universal build. For Win32 additions,
check [the registration and review procedure](../db/README.md#changing-an-export).
Per-game portability and behavior evidence belong in [testing notes](DIAGNOSTICS.md)
and the relevant game manifest. A release or PR also requires the checks in
[the contribution guide](../CONTRIBUTING.md).

The factory wrapper honors `PORT_FACTORY` for a deliberately supplied executable.
Without an override it checks the local build stamp before reusing a binary. Use
`PORT_FACTORY_REBUILD=1 tools/opsdb.sh doctor --repo .` to force recompilation.
The wrapper logs build decisions on stderr to preserve machine-readable stdout.
CI and SDK staging can supply isolated paths. Interactive builds, setup and
T3 commands share the same entry points.

## Compiler stores

Use `scripts/blood_db.sh path PROFILE [--slot NAME]`. The helper derives a stable
tag from the checkout root. Never share the same store between different
checkouts, concurrent builds, compiler profiles, or lint and test. Use
`ASPF_DB_SLOT=review2 ./dev check x86-ir` for another worker. Keep stores out
of the compiler workspace. `./dev cache status` shows the current usage.
`./dev cache plan` and `./dev clean --dry-run` are read-only previews.
The worktree settle hook uses the same checkout identity when it removes its
own disposable build stores. Never remove a store under an active builder.

## Storage

Give a new experiment or capture its own output directory. `./dev out` accepts
one of the six output categories below and a short label. It creates a unique
directory and prints its absolute path. Existing scripts can keep using their
current binary paths.

```sh
report="$(./dev out reports catalog-review)"
./dev packages --html "$report/packages.html"
./dev verify > "$report/verify.log" 2>&1
```

The primary checkout can have a large amount of non-source data. A directory
walk on a clone-aware volume may count shared extents multiple times. Measure
available space at the volume before estimating reclaimable bytes. Avoid a
recursive walk of packaged applications on every checkout or CI run.

| Destination | Contents | Retention |
|---|---|---|
| `out/port-factory`, `out/port-runner` | Current executable paths used by scripts and packaging | Replace on successful builds |
| `out/build/` | New intermediate products, compiler staging and scratch trees | Regenerable, per checkout |
| `out/cache/` | Reusable local content that is safe to rebuild | Limit by age and size after checking active jobs |
| `out/reports/` | Machine-readable summaries, offline navigation, test outputs | Keep reports used for acceptance |
| `out/captures/` | GPU captures, frame evidence, logs | Retain referenced comparisons, keep private |
| `out/releases/` | Signed products, staged applications and SDKs | Retain explicitly |
| `out/experiments/` | Named investigation runs with a date or revision | Review supporting evidence before removal |
| Outside the checkout | Local game installations, personal analysis DBs, Ghidra workspaces | Preserve separately, never stage |

On this checkout the earlier database exports and project files can continue
to use the existing ignored paths. New analysis should use a separate private
directory. The workspace helper never traverses captures, game installations,
or release bundles to find stale compiler stores.

To investigate a stale build, inspect `./dev cache status` and
`scripts/worktree.sh status` first. Use `scripts/blood_db.sh clean --dry-run`
to inspect the exact checkout store paths. `./dev clean --dry-run` also lists
known binaries, build and cache directories and staged shards. Both previews
leave workspace files in place. The cache cap and the existing stores are separate mechanisms.

## Reporting and releases

Run `./dev help` before copying old build transcripts. The active native AOT commands
include `aot-coverage`, `aot-prewarm` and `aot-static-obj`. The standalone source
emitters (`aot`, `aot-crate`) and Rust-only templates (`scaffold-dll`,
`scaffold-op`) are retired. Do not use them in build scripts. The [archive](history/README.md)
contains a pointer to their last revision for old output comparisons.

The first `./dev doctor` after a clean checkout can compile `port-factory`. A local
source change invalidates its stamp. Binary SDK installations and the `PORT_FACTORY`
override do not require a workspace, compiler store or network download.

`./dev catalogs check` validates the tracked bytes without invoking a guest.
`./dev catalogs registry` creates a fresh temporary route list in `out/reports`,
compares it to the receipt and removes that temporary list at exit. It never
rewrites reviewed metadata. See [the provider review process](../db/README.md)
for reviewing and recording intentional changes. The standalone registry list
is an inspection artifact with no host addresses or test fixtures.
