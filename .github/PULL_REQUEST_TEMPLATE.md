## Summary

<!-- Describe what this PR changes and why. -->

## Category
- [ ] New game target (`games/<id>/game.toml`)
- [ ] Win32 / CRT / COM / middleware API (`blood/packages/win32-*`)
- [ ] x86-64 → ARM64 translation / JIT / AOT (`blood/packages/x86-*`)
- [ ] Graphics / Shaders (`blood/packages/d3d12-*`, `dxil-*`, `native-*`, D3D11, Vulkan)
- [ ] Audio / Windowing / Input / iOS host
- [ ] Factory CLI / Diagnostics / Packaging (`blood/packages/port-factory`, `port-runner`, `factory-*`)
- [ ] Documentation / Tooling

## Verification

<!-- Report the exact commands you ran (with isolated BLOOD_DB) and their real outcomes (plus macOS version & Apple Silicon chip if hardware-tested). -->

- [ ] Relevant `blood --db <isolated> test packages/<name>` and `blood lint` (separate DB) pass with zero new warnings
- [ ] `bash scripts/audit_repo_hygiene.sh` and `tools/opsdb.sh doctor --repo .` exit 0 (`for g in tools/gen_*.py; do python3 "$g" --check; done` if tables/shards changed)
- [ ] `scripts/build_port_runner.sh` passes (for cross-cutting runtime changes; note if deferred to self-hosted CI due to RAM)

## Checklist

- [ ] No copyrighted game binaries, assets, screenshots, or personal dumps included
- [ ] No hardcoded personal paths (e.g. `/Users/<name>`, personal `/Volumes/...`)
- [ ] Universal packages under `blood/packages/` remain game-agnostic (no hardcoded game names or VAs)
- [ ] No anti-cheat or DRM circumvention
- [ ] Unimplemented APIs fail honestly with documented Windows error codes
