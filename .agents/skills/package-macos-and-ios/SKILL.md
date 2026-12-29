---
name: package-macos-and-ios
description: Package, optimize storage for, sign, deploy, and verify self-contained macOS .app bundles, iOS/iPadOS .app or .ipa bundles (zero MAP_JIT static .aot.o), physical iPhone/iPad devicectl installs, Steam game ports, external SSD exports, and ios/PortHost changes via port-factory. Use when running steam-port, steam-convert, bundle-verify, ios-bundle, ios-verify, aot-static-obj, optimize-assets, deploying to an iPhone/iPad, or editing ios/PortHost or bink2-codec.
---

# Package Portable macOS `.app` & iOS `.app`/`.ipa` Bundles

Never commit `.app/`, `.ipa`, game binaries/assets, signing profiles, or personal `/Users/<name>`
or `/Volumes/` paths. Read [ios_device_and_storage.md](./references/ios_device_and_storage.md) for
the full physical iPhone/iPad `xcodebuild` + `devicectl` deploy recipe, `ios/PortHost` C FFI
table, multi-bank `.aot.o` linker rules, and `KB2v` HEVC container layout.

## 1. Self-Contained Bundling Invariants (macOS & iOS)

1. **Bundle all game binaries, DLLs, assets, manifests, and portable shaders inside the `.app`:**
   - macOS: `<App>.app/Contents/Resources/{game.toml,Game/,AotCache/,ShaderCache/}`
   - iOS (flat bundle): `<App>.app/{game.toml,Game/,ShaderCache/,Info.plist,PkgInfo}`
   - Do **not** depend on ad-hoc `~/Documents/Game` mapping workarounds for packaged apps.
2. **Keep bundle directories strictly read-only at runtime** so `codesign --verify --deep --strict`
   never breaks after launch. Seed caches pass via `PORT_AOT_FALLBACK_DIR`,
   `PORT_SHADER_CACHE_FALLBACK`, and `PORT_PSO_MANIFEST_FALLBACK`; all mutable saves/caches write
   into the user container (`~/Translator` on macOS, `~/Library/Application Support/Translator` on iOS).
3. **Never bundle host-specific `*.mtl4a` files** — ship portable `LC_UUID`-keyed Tier-1 `.aw2s` +
   `pso_manifest/records.p2m` so cold devices prewarm their own GPU's `MTL4Archive` automatically.

## 2. macOS Portable `.app` & Steam Workflow

```sh
# One-time setup: install native ARM64 SteamRE/DepotDownloader
tools/opsdb.sh steam-setup

# Scan local libraries or download/repair a Win64 Steam depot (Steam Mobile QR supported)
tools/opsdb.sh steam-scan
tools/opsdb.sh steam-download <AppID_or_Title> --qr --validate

# One-command full pipeline (or convert an existing game directory)
tools/opsdb.sh steam-port <AppID_or_Title> --qr --copy-to /Volumes/MySSD
tools/opsdb.sh steam-convert /path/to/Game --format app --copy-game --max-fns 0 \
  --bundle-shader-cache --out out/apps/MyGame.app

# Verify portability & export to SSD (or launch interactive UI: `tools/opsdb.sh launcher`)
tools/opsdb.sh bundles
tools/opsdb.sh bundle-verify out/apps/MyGame.app
tools/opsdb.sh bundle-export out/apps/MyGame.app /Volumes/MySSD
```

- Native macOS builds stage `port-runner` without MSC or DXILConv (the legacy `dxil-metald` daemon
  and `port-game-launcher` binary were retired to `legacy-rust`; `port-runner-cli` drives async
  `xcrun metal`/`metallib` compilation in-process). Check `native-no-msc` and cold launch with a
  clean environment. Sealed builds report `sealed-no-msc`. Only explicit `msc` or `prefer-native`
  local builds may use `--bundle-msc`. Keep reference libraries out of Runtime and distributed apps.
- Use `ios-bundle --from-mac-capture DIR` to build target AIR from the original requests.
- *(The legacy AW2-specific `scripts/package_app.sh` and `aw2-loader` are archived on `legacy-rust`;
  Alan Wake 2 bundles through universal `steam-convert` / `bundle-app`.)*

## 3. iOS / iPadOS Zero-`MAP_JIT` `.app` / `.ipa` & Physical Device Deploy

Non-jailbroken iOS apps cannot map `MAP_JIT` pages. Compile every guest `.exe`/`.dll` offline on
macOS into Apple-signed ARM64 Mach-O `.aot.o` objects (`blood/packages/factory-bundle/static_aot.blood`)
linked directly into signed `__TEXT`:

```sh
# 1. Build universal runner (46.76 GiB RSS) + release iOS staticlibs (46.80 GiB RSS) on Blood 0.0.26
scripts/build_port_runner.sh --release --db /tmp/aspf-runner-db -o out/port-runner
scripts/build_ios_staticlibs.sh --core --core-pkg port-ios-host --target ios-arm64 --opt s
# Outputs: out/ios-staticlibs/libport_ios_host_ios.a + libaspf_cryptokit.a + ios_link_flags.txt

# 2. Emit signed static ARM64 .aot.o objects (multi-bank GOT veneers, zero BRANCH26)
tools/opsdb.sh aot-static-obj /path/to/Game.exe --out out/ios-aot --platform ios
# (or: ./out/port-runner --manifest games/<id>/game.toml --game-dir /path/to/Game --emit-static-o out/ios-aot --static-platform ios)

# 3. One-command iOS device .ipa (+ optional XcodeGen project.yml)
tools/opsdb.sh ios-bundle /path/to/Game \
  --target device --release \
  --manifest games/<id>/game.toml \
  --bundle-shader-cache \
  --optimize-storage high \
  --sign "Apple Development: ..." \
  --provisioning-profile /path/to/profile.mobileprovision \
  --out out/ios/MyGame.ipa --xcode-project

tools/opsdb.sh ios-verify out/ios/MyGame.ipa

# 4. Install onto connected physical iPhone / iPad via devicectl
xcrun devicectl list devices
xcrun devicectl device install app --device <DEVICE_UDID> /path/to/MyGame.app
```

Keep `blood/packages/port-ios-host/` and `ios/PortHost/PortHost-Bridging-Header.h` in exact
lockstep when editing the Swift host. On iOS, `port-ios-host` stays strictly `.Process`-free and
shaders run in cache-only mode (all shaders must be precompiled on macOS into `ShaderCache/`).

## 4. Universal Storage Optimization (`optimize-assets` & `bink2-codec`)

```sh
tools/opsdb.sh optimize-assets /path/to/Game --out /path/to/Game_Opt \
  --manifest games/<id>/game.toml --profile compact --dry-run
```

- **Profiles:** `none`, `lossless`, `high` (1080p `KB2v` VideoToolbox HEVC + 2K DDS mip cap),
  `compact` (720p `KB2v` VideoToolbox HEVC + 1K DDS mip cap).
- Always preserves static `.aot.o` DLLs, negative `[runtime].builtin_overrides`, and
  `[storage].keep_dlls`.

## Verification Checklist

```sh
tools/opsdb.sh bundle-verify out/apps/MyGame.app
tools/opsdb.sh ios-verify out/ios/MyGame.ipa
(cd blood && blood --db /tmp/aspf-test-db test packages/factory-bundle)
(cd blood && blood --db /tmp/aspf-test-db test packages/port-factory)
(cd blood && blood --db /tmp/aspf-test-db test packages/bink2-codec)
scripts/build_ios_staticlibs.sh --core --core-pkg port-ios-host --target ios-arm64 --opt s
```
