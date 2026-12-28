---
name: Bug Report
about: Report a bug in x86, win32, d3d12, shader, port-runner, or port-factory packages
title: "[Bug] "
labels: bug
---

> **Reminder:** Never attach copyrighted game files or assets, and scrub personal paths (`/Users/<name>`) from logs.

### Component
- [ ] `blood/packages/x86-*` (decoder / JIT / AOT / SEH)
- [ ] `blood/packages/win32-*` (Win32 / CRT / D3D11 / Vulkan / audio / input)
- [ ] `blood/packages/d3d12-*` / `dxil-*` / `native-*` / `shader-*` (Metal 4 / MetalFX / shaders)
- [ ] `port-runner` / `port-factory` / `ios/PortHost` / `macos/ASPF`
- [ ] `games/*` manifests

### Environment
- **Apple Silicon chip & macOS/iOS version:**
- **Commit SHA:**

### Reproduction Steps & Expected vs. Actual Behavior

### Logs / Diagnostics
(Output from `port-runner -v` / `PORT_LOG_DIR`, `tools/opsdb.sh verify-x86`, or `MTL_DEBUG_LAYER=1` if relevant.)
