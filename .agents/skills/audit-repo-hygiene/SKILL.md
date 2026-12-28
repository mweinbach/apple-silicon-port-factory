---
name: audit-repo-hygiene
description: Audit the repository before commits, PRs, or public pushes to verify zero copyrighted game files or assets, zero hardcoded personal paths or emails, zero git submodules, plain-text db/*.tsv storage, strict Blood package boundaries, handle-tag uniqueness, LGPL headers, and db catalog sync via tools/opsdb.sh doctor. Use when preparing a public release, reviewing a PR, or checking repo cleanliness.
---

# Audit Repository Hygiene, Boundaries & Public-Release Readiness

Use this workflow before opening a PR, pushing to a public remote, or after bringing up a new game
to guarantee the repository stays clean, legal, portable, and single-repo.

## Quick Automated Audit

Run the bundled read-only audit script:

```sh
# Audit all tracked files (fast, read-only)
scripts/audit_repo_hygiene.sh

# Audit staged changes before committing + verify db/*.tsv sync via doctor
scripts/audit_repo_hygiene.sh --staged --doctor
```

## Manual & Policy Checklist

1. **Zero copyrighted game files, binaries, assets, or captures.**
   - Never commit `.exe`, `.dll`, `.rmdblob`, `.rmdtoc`, `.binrfx`, `.bnk`, `.wem`, `.bk2`, `.pak`,
     `.ucas`, `.utoc`, `.app/`, `.ipa`, `.mobileprovision`, game screenshots, or Steam HTML dumps.
   - All game-dependent tests must read paths from `--game-dir`, `--pe`, `PORT_GAME_DIR`,
     `AW2_GAME_DIR`, or `AW2_EXE` and skip cleanly when unset.
2. **Zero hardcoded personal machine paths or private metadata.**
   - No `/Users/<real_name>`, personal `/Volumes/<drive>`, personal emails, or Steam account IDs in
     tracked source, tests, scripts, or docs (use generic placeholders like `/path/to/Game` or
     `/Users/<name>` in docs).
   - Keep local git commits configured with your intended public/noreply author email.
   - Never push private/archive branches (such as `local/archive-full-history` or `refs/t3/*`) to a
     public remote.
3. **Single repo, zero submodules, plain-text `db/` catalogs.**
   - `.gitmodules` must not exist; `third_party/` stays gitignored and is populated on demand via
     `./scripts/third_party.sh` (shallow `git clone`, defaulting to `--minimal`: `directx-headers`
     + `vgmstream`).
   - All active `db/*.tsv` catalogs checked by `tools/opsdb.sh doctor --repo .`
     (`db/ops_x86_to_arm64.tsv`, `db/win32_apis.tsv`, `db/shader_formats.tsv`,
     `db/game_profiles.tsv`, `db/isa_coverage.tsv`, `db/stub_inventory.tsv`, etc.) are plain text —
     no Git LFS is needed. (The legacy large Alan Wake 2 analysis tables `db/progress.tsv`,
     `db/throws.tsv`, `db/dll_progress.tsv`, and `db/ret_liveness*.tsv` live on `legacy-rust`.)
4. **Hard Blood package boundaries (`[3/10]`, `[8/10]`, `[9/10]`, `[10/10]`).**
   - `blood/packages/` must contain zero game-specific VAs, hardcoded game names (outside
     `factory-catalogs` catalog metadata), or engine asset parsers.
   - `blood/packages/win32-*/` must contain zero `port-metal4`, `Metal`, `MetalFX`, or `objc2`
     references (`[8/10]`), and `win32-*` handle top-byte tags must stay unique (`[9/10]`).
   - `blood/packages/` `LGPL-2.1-or-later` headers are restricted to `win32-*/` and the allowlisted
     `port-manifest` files with per-file SPDX + upstream copyright headers (`[10/10]`).
   - Post-cutover, zero tracked `.rs`, `Cargo.toml`, or `Cargo.lock` files remain on the active
     branch (the Rust workspace is archived on `legacy-rust`).
5. **Catalog sync & experimental/BYOG framing.**
   - Run `tools/opsdb.sh doctor --repo .` (exits non-zero on drift across `db/ops_x86_to_arm64.tsv`,
     `db/win32_apis.tsv`, `db/shader_formats.tsv`, `db/game_profiles.tsv`, `db/stub_inventory.tsv`,
     and `docs/STATUS.md` `<!-- opsdb:catalog -->` blocks).
   - Keep workspace licensing (`LICENSE-MIT`, `LICENSE-APACHE`, `LICENSE-LGPL-2.1`),
     `THIRD_PARTY_NOTICES.md` (including Wine / `LGPL-2.1-or-later` attributions where applicable),
     and experimental / legally-owned-games-only / no-anticheat-bypass framing intact.
