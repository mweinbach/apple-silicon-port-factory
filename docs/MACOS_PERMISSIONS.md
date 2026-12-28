# macOS Permissions, Bookmarks, and Signing Model

This document records the primary-source macOS permission and code-signing design used by
packaged `.app` bundles built with `port-factory steam-convert` and executed by `port-runner`.

## Primary-Source Findings on macOS 27.3 (`MacOSX27.3.sdk`)

Inspected directly on macOS 27.3 (`Darwin 27.3.0`) against `MacOSX27.3.sdk`, Xcode 27.3
`CoreBuildSystem.xcspec`, `man codesign`, `man tccutil`, `man spctl`, and
`/System/Library/Sandbox/Profiles/application.sb`:

- **No new macOS 27.3 general file-access TCC API**: File-access TCC remains driven by standard
  TCC domains (such as `kTCCServiceSystemPolicyRemovableVolumes` +
  `NSRemovableVolumesUsageDescription`), `NSOpenPanel`, and `NSURL` security-scoped bookmarks
  (`NSURLBookmarkCreationWithSecurityScope`, `NSURLBookmarkCreationSecurityScopeAllowOnlyReadAccess`,
  `NSURLBookmarkResolutionWithSecurityScope`, `startAccessingSecurityScopedResource` /
  `stopAccessingSecurityScopedResource`).
- **New macOS 26.x / 27.x SDK additions are orthogonal**:
  - `Security.framework/Headers/CSCommon.h` (macOS 27.0+): dual-signing post-quantum code-signing
    selection flags (`kSecCSUseClassicalSignature`, `kSecCSUsePostQuantumSignature`).
  - Xcode 27.3 `CoreBuildSystem.xcspec`: Enhanced Security / Hardened Process entitlements
    (`com.apple.security.hardened-process*`) alongside Hardened Runtime (`com.apple.security.cs.*`).
  - `PermissionKit.framework` (macOS 26.0+): Screen Time / Family communication limits only.
  - `AccessoryAccess.framework` (macOS 27.0+): USB accessory matching only.
  - `GameSave.framework`: optional iCloud-synced game save containers, not local TCC.
- **Quarantine stripping is explicitly disallowed**:
  - `/System/Library/Sandbox/Profiles/application.sb` denies `file-write-xattr` on
    `com.apple.quarantine` without Apple's private entitlement
    `com.apple.private.app-sandbox.unquarantine`.
  - Removing `com.apple.quarantine` from inside a launcher also mutates the `.app` bundle at
    runtime and can trigger avoidable removable-volume / TCC prompts.
- **Ad-hoc signing vs Hardened Runtime (`--options runtime`)**:
  - Verified empirically on macOS 27.3: enabling `--options runtime` on an ad-hoc (`--sign -`)
    executable turns on Library Validation with no Team ID, which breaks `dlopen` of bundled
    non-platform dylibs (`Contents/Frameworks/libmetalirconverter.dylib`, etc.) unless
    `com.apple.security.cs.disable-library-validation` is added.
  - When signing with a real certificate identity (`Developer ID Application` or
    `Apple Development`), all nested dylibs and executables share one Team ID, so Hardened Runtime
    works cleanly with Library Validation intact and only `com.apple.security.cs.allow-jit`.
- **Gatekeeper behavior (macOS 15 Sequoia through macOS 27.3)**:
  - The legacy Finder right-click → Open override for unsigned/ad-hoc quarantined apps is gone.
  - Ad-hoc signed bundles copied or downloaded with quarantine require a one-time user approval in
    **System Settings → Privacy & Security → Open Anyway**.
  - Frictionless Gatekeeper launch on another Mac requires signing with a
    `Developer ID Application` certificate (`--sign-identity` / `PORT_CODESIGN_IDENTITY`),
    Hardened Runtime + secure timestamp (`--options runtime --timestamp`), and Apple notarization
    (`xcrun notarytool submit` + `xcrun stapler staple`).

## Narrow Permission & Runtime Design

1. **Minimal `Info.plist` privacy declarations**:
   - Declares `NSRemovableVolumesUsageDescription` with a clear user-facing explanation of why
     macOS prompts when the `.app` bundle runs from an external drive.
   - Declares zero broad or unused privacy keys (no Camera, Microphone, Documents, Desktop,
     Downloads, AppleEvents, System Administration, Contacts, or Location keys).
2. **Strictly bounded runtime filesystem footprint**:
   - At runtime, packaged `.app` bundles treat their own bundle directory as **read-only** and
     write only to:
     - `~/Translator` (virtual `C:\` prefix, saves, shader caches, and persisted folder bookmarks)
     - `~/Library/Caches` (`port-factory/aot` block caches)
     - `~/Library/Logs` (diagnostic logs)
   - Never requires Full Disk Access.
   - Startup error alerts use native AppKit `NSAlert` directly (zero `/usr/bin/osascript`
     subprocesses).
3. **External game folders via `NSOpenPanel` + security-scoped bookmarks**:
   - Self-contained bundles (`Contents/Resources/Game/<exe>`) read game assets directly from inside
     the bundle.
   - When a bundle references an external game directory outside `.app`, `port-runner` resolves a
     persisted read-only security-scoped bookmark from `~/Translator/Bookmarks/<key>.bookmark`
     (calling `startAccessingSecurityScopedResource` / `stopAccessingSecurityScopedResource` via
     RAII) or prompts the user with a native `NSOpenPanel` folder picker and persists the scoped
     bookmark.
4. **Minimal entitlements & honest code signing**:
   - `Contents/Frameworks/*.dylib`: zero entitlements *(the legacy `dxil-metald` helper was retired to `legacy-rust`)*.
   - `Contents/MacOS/port-runner` and the outer `.app`: minimal
     `com.apple.security.cs.allow-jit` only (needed by `x86-runtime`'s `MAP_JIT` ARM64 block
     pages). Zero `disable-library-validation`, `allow-dyld-environment-variables`,
     `allow-unsigned-executable-memory`, `files.all`, or private TCC entitlements.
   - Pass `--sign-identity "<Identity>"` to `port-factory steam-convert` (or set
     `PORT_CODESIGN_IDENTITY`) to sign with a real certificate, automatically enabling Hardened
     Runtime (`--options runtime`) and secure timestamp (`--timestamp` for `Developer ID`).
   - Otherwise, bundles are ad-hoc signed (`-`) with `allow-jit` (no Hardened Runtime) and zero
     quarantine-stripping code or scripts.
5. **Automated enforcement in `port-factory bundle-verify`**:
   - `privacy_usage_descriptions`: verifies real `NSRemovableVolumesUsageDescription` and rejects
     broad/unused privacy keys.
   - `entitlements`: verifies minimal `allow-jit` on runtime/bundle, zero entitlements on
     bundled dylibs, zero forbidden entitlements, and consistent Hardened Runtime
     flags for the chosen signing identity.
   - `no_quarantine_stripping`: verifies zero `com.apple.quarantine` stripping code or `xattr`
     deletion scripts are shipped inside the `.app` bundle.
