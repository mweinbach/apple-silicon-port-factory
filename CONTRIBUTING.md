# Contributing to Apple Silicon Port Factory

Thank you for your interest in contributing! This is an **experimental** project dedicated to
running legitimate Windows x86-64 games that users already legally own on Apple Silicon (macOS and
iOS) via Metal 4, MetalFX, and native ARM64 translation.

Please read [AGENTS.md](AGENTS.md) and [blood/README.md](blood/README.md) alongside this guide
for detailed package boundaries, build commands, and repo conventions.

The sole active runtime is the **Blood `0.0.26`** workspace under `blood/` (see [package index](docs/ARCHITECTURE.md)). The
legacy Rust workspace (`crates/` and `games/alan-wake-2/crates/`) is archived on the
deletion-protected `legacy-rust` branch and `archive/legacy-rust` tag.

---

## Finding code and validating a change

Use [the workflow guide](docs/WORKFLOW.md) to build with isolated stores, [the generated package index](docs/ARCHITECTURE.md)
to find owners and consumers, and [the catalog guide](db/README.md) for Win32 export changes.
A PR that touches a public API includes the DLL/name/ordinal delta, provider limitations,
and the guest behavior that was tested. If the manifest changes, run `./dev packages --write`.

## Ground Rules

1. **Never commit copyrighted game files, binaries, assets, or captures.**
   No `.exe`, `.dll`, `.rmdblob`, `.rmdtoc`, `.binrfx`, `.bnk`, `.wem`, `.bk2`, `.pak`, `.ucas`,
   `.utoc`, `.app/`, `.ipa`, game screenshots, or Steam library HTML dumps.
2. **Never hardcode personal machine paths.**
   No `/Users/<name>`, personal `/Volumes/<drive>`, or launcher-specific personal directories in
   code, tests, scripts, or docs. Always read game locations from CLI flags (`--game-dir`, `--pe`)
   or environment variables (`PORT_GAME_DIR`, `AW2_GAME_DIR`), and make tests that depend on a local
   game install skip cleanly when the env var is unset.
3. **Keep `blood/packages/` completely game-agnostic.**
   Do not add game-specific virtual addresses, hardcoded game names, or engine-specific hacks to
   `blood/packages/` (outside catalog metadata in `factory-catalogs`). Configure per-game behavior
   declaratively in `games/<id>/game.toml` or via universal configuration and hook interfaces.
4. **No anti-cheat or DRM bypasses.**
   Anti-cheat and DRM requirements must be detected and reported honestly. PRs that attempt to
   circumvent kernel anti-cheat or DRM protections will not be accepted.
5. **Be honest about stubs and errors.**
   Never fake success or silently `memcpy` past an unimplemented API. Unimplemented exports should
   report the gap honestly and return the documented Windows failure code.
6. **Keep Metal calls inside `port-metal4` / `metal-core` / backend packages.**
   Never reference Metal, `port-metal4`, or `objc2` inside `blood/packages/win32-*` (enforced by
   `scripts/audit_repo_hygiene.sh` `[8/10]`).

---

## Adding a New Game Target

Most games need **zero custom code** — just a declarative manifest plus any genuinely missing
Win32, x86-64, or graphics fixes in the universal Blood packages:

1. **Audit your legally owned Windows install:**
   ```sh
   tools/opsdb.sh scan /path/to/Game
   tools/opsdb.sh win32-audit /path/to/Game
   tools/opsdb.sh anticheat-audit /path/to/Game/Game.exe
   tools/opsdb.sh app-audit /path/to/Game/Game.exe
   tools/opsdb.sh runtime-audit /path/to/Game
   ```
2. **Create a manifest from the starter template:**
   ```sh
   mkdir -p games/<game-id>
   cp games/_template/game.toml games/<game-id>/game.toml
   ```
   Edit `games/<game-id>/game.toml` with the game's `id`, `name`, `exe`, virtual `win_dir`,
   optional `steam_app_id`, and runtime flags (`builtin_overrides`, `args`, etc.).
3. **Prewarm the ARM64 `.aot` block cache and test booting:**
   ```sh
   ./dev build runner
   ./out/port-runner --manifest games/<game-id>/game.toml --game-dir /path/to/Game --prewarm-aot
   ./out/port-runner --manifest games/<game-id>/game.toml --game-dir /path/to/Game
   ```
4. **Fix universal blockers (when encountered):**
   - **Missing Win32/CRT/COM export (`UNIMPLEMENTED foo.dll!Bar`):**
     Implement it in `blood/packages/win32-*/` (see `.agents/skills/implement-win32-api/SKILL.md`),
     add a unit test, and regenerate generated tables/shards if applicable
     (`for g in tools/gen_*.py; do python3 "$g" --check; done`). Commit any updated plain-text
     `db/*.tsv` or `blood/data/*.tsv` alongside your change.
   - **Missing or buggy x86-64 instruction:**
     Implement it in `blood/packages/x86-*`, add unit/differential tests, and sync
     `db/ops_x86_to_arm64.tsv` via `tools/opsdb.sh ops-db --sync` if you added a new catalog entry.
   - **D3D12 / D3D11 / Vulkan / shader bug:**
     Fix it in `blood/packages/d3d12-*`, `win32-d3d11/`, `vulkan-*` / `win32-vulkan*`, or
     `dxil-*` / `native-*` / `shader-*` with a regression test.
5. **Document test results honestly in your PR** (what boots/renders, what still fails, macOS
   version, Apple Silicon chip, and what tests you ran).

---

## Before Opening a Pull Request

Run the relevant checks from `blood/` using **isolated `BLOOD_DB` directories** (never reuse a
`BLOOD_DB` across worktrees or run `blood test` in the same DB after `blood lint`; pass strictly
one `packages/<name>` per `blood test` invocation), and confirm zero compiler/lint warnings in
files you touched:

```sh
# 1. Hygiene, generators, and catalog check
bash scripts/audit_repo_hygiene.sh
for g in tools/gen_*.py; do python3 "$g" --check; done
tools/opsdb.sh doctor --repo .

# 2. Affected package tests & lint (separate isolated DBs!)
./dev test <name>
./dev lint packages/<name>/<file>.blood

# 3. Full typecheck (~13.5 GiB RSS) and universal runner build (~46.8 GiB RSS)
./dev check
./dev build runner
# 4. macOS SwiftUI launcher tests (if touching macos/ASPF or CLI JSON contracts)
swift test --package-path macos/ASPF
```

Follow [blood/README.md](blood/README.md) (keep `blood/packages/` game-agnostic, run `blood`
commands from `blood/` rather than inside a member directory, and never commit `.blood/` stores or
`blood/packages/port-runner/prebuilt/`).

The headless Win32 guest corpus lives under `tests/guest-corpus/` and compiles its Windows x86-64
fixtures with Zig 0.16.0. Install that version on your PATH or set `ZIG` to its executable, then
run `python3 tools/blood_guest_corpus.py --runner ./out/port-runner`.

Continuous integration (`.github/workflows/ci.yml`) runs hygiene, Python, and offline generator
checks (`gen_blood_ordinals.py` runs when `third_party/wine-12` is present) on `ubuntu-latest`, and
`swift test` plus `port-factory` (`3.93 GiB` RSS) + `doctor` on standard hosted `xcode-27` (arm64,
`7 GiB` RAM assumption, no physical GPU; selects Xcode `27.3+` for Metal 4.1 SDK). Because full
`blood check` (`13.47 GiB`),
`port-runner` (`46.76 GiB`), and iOS staticlibs (`46.80 GiB`) exceed `7 GiB`, those builds plus
hardware Metal 4, audio, and end-to-end suites run on high-RAM self-hosted Apple Silicon runners
(`>= 64 GiB`; see `.github/workflows/gpu-e2e.yml` and [docs/GPU_CI.md](docs/GPU_CI.md)) or locally.

Use small, focused commits following `<area>: <imperative summary>` (for example:
`win32: implement GetFileInformationByHandleEx`, `x86-runtime: lower vpermq in ARM64 JIT`,
`games: add manifest for <title>`).

## Licensing of Contributions

- **Original code (`MIT OR Apache-2.0`):** Unless you explicitly state otherwise, any original
  contribution intentionally submitted for inclusion in this project shall be dual-licensed under
  the MIT License and Apache License 2.0 (see [LICENSE-MIT](LICENSE-MIT) and
  [LICENSE-APACHE](LICENSE-APACHE)), without any additional terms or conditions.
- **Ported / derived `LGPL-2.1-or-later` code (e.g., Wine 11.23):** Contributions that port or
  adapt reference implementations from [Wine](https://www.winehq.org/) (Wine 11.23) or other
  `LGPL-2.1-or-later` open-source sources are explicitly permitted under the GNU Lesser General
  Public License v2.1 or later (see [LICENSE-LGPL-2.1](LICENSE-LGPL-2.1)). Such contributions must:
  1. Include a clear upstream attribution and `LGPL-2.1-or-later` notice in each ported or derived
     source file,
  2. Document or update the upstream attribution in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md),
     and
  3. Keep the repository free of stray upstream source trees, GPL-only (non-LGPL) code, or
     proprietary code.

The combined workspace SPDX expression is `(MIT OR Apache-2.0) AND LGPL-2.1-or-later`.
