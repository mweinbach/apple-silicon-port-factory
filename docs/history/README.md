# Historical records

These are dated evidence records. The [current status](../STATUS.md),
[open tasks](../TODOS.md), and [package index](../ARCHITECTURE.md) are the active
references. When looking up implementation details, prefer the current sources.

| Record | What belongs here |
|---|---|
| [Implementation and verification log](STATUS.md) | Details of earlier subsystem work, hardware and fixture boundaries. |
| [Completed tasks](TODOS.md) | The full backlog snapshot, including links to the original evidence. |
| [Milestones](WHATS_NEXT.md) | The completed port and provider milestones. |

The runtime before the Blood cutover and its tools live on `legacy-rust` under
the tag `archive/legacy-rust`. The catalog just before schema v2 and the last
standalone Rust source generators are in the Git history of the current branch.
For a migration audit, show that revision in a scratch file without switching
your working tree or linking old provider tables.

```sh
mkdir -p out/reports
git show bab424e00:db/win32_apis.tsv > out/reports/v1-provenance.tsv
python3 -B tools/win32_catalog.py expand --out out/reports/projected-v1.tsv \
  --provenance out/reports/v1-provenance.tsv
```

The current failing labels remain visible in the expanded version. Older
readers still see the identifiers, categories and ordinal aliases they expect.
New rows have neutral historical fields. An old row with new behavior keeps
its current classification. Existing public builds do not depend on Git tags or
legacy references to run.

[Database ownership](../../db/README.md) · [Blood workflow](../WORKFLOW.md) · [Documentation index](../README.md)
