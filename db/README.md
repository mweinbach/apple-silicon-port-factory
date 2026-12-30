# Which data should I edit?

A clean checkout contains reviewable text. Compiler stores (`BLOOD_DB`), large
analysis databases and test captures have separate lifetimes. See [local output
policy](../docs/WORKFLOW.md#storage). Use `./dev catalogs check` from the root
for data edits. All paths in this directory stay stable for existing consumers.

| File | Owner and edit rule | What checks it |
|---|---|---|
| [win32_apis.tsv](win32_apis.tsv) | Public export identities and reviewed provider limits. See below. | Doctor, Python schema tests, live registry |
| [win32_registry.tsv](win32_registry.tsv) | Review receipt from the full Blood registry, one summary per DLL. | Offline digest plus registration comparison |
| [wine12_exports.tsv](wine12_exports.tsv) | Supplemental forwards and explicit exception routes, including system calls. Edit alongside the matching provider rows. | `gen_blood_dll_tables.py --check`, table parity, guest tests |
| [stub_inventory.tsv](stub_inventory.tsv) | Reviewed baseline of stub and failing **exports**, generated from the active Win32 catalog. | Doctor, `stub-sync --check` and [backlog](../docs/stub-backlog.md) |
| [ops_x86_to_arm64.tsv](ops_x86_to_arm64.tsv) | Generated from [integer](../blood/packages/factory-catalogs/ops_db_gp.blood) and [SIMD](../blood/packages/factory-catalogs/ops_db_simd.blood) records. | `tools/opsdb.sh ops-db --check` |
| [shader_formats.tsv](shader_formats.tsv) | Generated from [shader-cache](../blood/packages/shader-cache/formats.blood). | `tools/opsdb.sh shader-formats --check` |
| [game_profiles.tsv](game_profiles.tsv) | Generated from [profile definitions](../blood/packages/factory-catalogs/game_profiles.blood). | `tools/opsdb.sh game-profiles --check` |
| [compatibility.tsv](compatibility.tsv) | Human observations on stated platforms, versions and test machines. Preserve the evidence link. | `tools/opsdb.sh compatibility` and schema checks |
| [bench_baselines.json](bench_baselines.json) | Explicit benchmark baselines by chip. Refresh only after a controlled comparison. | `tools/opsdb.sh bench --help` |
| [isa_coverage.tsv](isa_coverage.tsv) | Frozen full instruction-form reference. Preserve exclusions and the version of the enumerator. | Doctor checks format, op families and live JIT names |
| [a64_encodings.tsv](a64_encodings.tsv) · [a64_emitter_matches.tsv](a64_emitter_matches.tsv) | ARM forms and emitter matches. Retain the offline snapshots. | [Emitter verification](../docs/DIAGNOSTICS.md). Doctor counts the rows. |
| [ops_profiles.tsv](ops_profiles.tsv) | Historical scan observations. There is no active recorder. | Preserve as historical evidence. Write new scan reports to `out/reports/`. |

## Changing an export

1. Update the owning Blood package, its tests and any changed domain declaration in
   [the shard manifest](../blood/data/win32_shards.json). Look up ownership with
   `./dev packages <component>`. Treat sharded code as generated when the generator owns it.
2. Edit the compact TSV in canonical order. The key is **DLL, symbol, ordinal**.
   Preserve case, decorated names, named ordinal aliases, and `#123` ordinal-only keys.
   `-` denotes an absent ordinal. Keep explicit relative provider order for aliases.
   `provider` is either `builtin` for the main surface (including forwards) or
   `wine12` for a supplemental route in `wine12_exports.tsv`. A provider describes
   where the binding came from. It cannot identify an implementation body.
3. Judge behavior separately. `real` requires a working implementation, `partial`
   has known limits, `stub` is an explicit Wine exception route, `failing` denotes a
   known unsupported or unavailable provider. A pointer, data address or successful
   import does not establish a working implementation. Run guest tests for behavior.
   The 96 `msnet32.dll` ordinal slots have handlers that explicitly return
   `ERROR_NOT_SUPPORTED`. [Provider](../blood/packages/win32-t3-net-ras-5/msnet32.blood).
4. When a mapping changes, run the universal registry test. The runner registers
   native providers, forwarders and the Wine supplement. It compares the resolved
   code/data routes and named ordinals. The host comparator checks direct names
   and ordinals, additional keys and the provider route types across all DLLs.

   ```sh
   review="$(./dev out reports registry)"
   ./dev catalogs registry --report "$review/differences.tsv"
   # After inspecting differences, review the newly captured universal registry.
   ./dev catalogs registry --reviewed
   git diff -- db/win32_registry.tsv
   ```

   The per-DLL receipt contains counts and a sorted SHA-256 digest of the observed
   routes, excluding run-specific addresses. Extra keys include aliases. The
   initial universal run has 2,350 extra keys and 20 unavailable named routes
   with a reviewed failing status. A digest change requires review even when
   the total count is unchanged. Use the full profile. A pruned app cannot
   certify the universal table. Never substitute a source scan for the live run.
   The optional report lists each extra key and each known missing failing
   route. Keep it with local evidence. For a new DLL, add a receipt row with
   its reviewed category, three zero counts and a 64-zero placeholder digest.
   Check the category against `Win32Category.for_dll`. The live refresh fills
   the counts and digest. A drift check alone never changes the receipt.
5. Run `tools/opsdb.sh stub-diff --check`. `stub-sync` refuses new limitations.
   Review any new failure before explicitly replacing the baseline. Improvements
   can use `tools/opsdb.sh stub-sync`. Regenerate the index with
   `tools/opsdb.sh stub-backlog --write`, then run `./dev doctor --fix` for
   derived files and `./dev verify`. A doctor failure on the registry receipt
   blocks automatic fixes. It requires independent live confirmation.
6. For compatibility audits, use `tools/opsdb.sh win32-stats --search QueryName`
   or `tools/opsdb.sh win32-audit <file>`. `win32-sync --check` checks byte
   ordering and schema only. `./dev catalogs check` also checks the receipt and
   Wine supplement. Neither proves a successful application boot.

## File contracts and history

The canonical header is `dll symbol ordinal provider impl_kind` with literal
tabs. Category is computed by `Win32Category.for_dll`. Symbols that share
an implementation or ordinal have distinct catalog semantics. Avoid using
`(dll,symbol)` as a unique primary key. The reader accepts both the compact
layout and the older seven-column SDK input. Old paths never drive routing.
Use an explicit compatibility file for tools with a fixed seven-column parser.

```sh
mkdir -p out/reports
python3 -B tools/win32_catalog.py expand --out out/reports/win32-v1.tsv
```

The historical Win32 catalog at `bab424e00` preserves its historical implementation
paths. For a historical comparison, recover that one file with `git show` and
pass it to `expand --provenance`. The exporter matches by the three-field key,
preserves current status, and never treats the archived code as an active
provider. The history is optional. A fresh clone, SDK staging, CI and catalog
checks can all run from the checked-in Blood workspace.

The lightweight receipt is a change detector. Updating the receipt by hand can
hide a change from an offline check. Use the universal runner test to
independently compare DLLs, names and ordinals. Behavioral qualification still
requires tests using the guest ABI.

The SDK build writes the seven-column file at the same SDK path. The new schema
keeps the three identity columns and the implementation label in their original
positions. V1 uses a blank historical implementation reference (`-`), the DLL
category, and the current catalog file as provenance. Provider identity controls
the Wine fallback rule in [resolution](../blood/packages/factory-catalogs/win32_db.blood)
and [Wine supplement generation](../tools/wine_bindings.py). [SDK build](../scripts/build_runtime_sdk.sh)
also uses this projection. Existing compatibility data imports use the same reader.

The type of an export route (native function, data, forward, wine-stub) comes
from registration. The availability labels belong to a reviewer. DLL aliases
and symbols with more than one ordinal require explicit parity checks. Missing
or stale receipts require review. GPU CI and `./dev catalogs registry` check
the complete profile. Generic CI only checks the last reviewed receipt.
