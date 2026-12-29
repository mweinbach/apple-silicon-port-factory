# ASPF releases for Apple Silicon

macOS and iOS builds use the built-in native converter with Xcode’s Metal tools.
Verify with MSC absent. The `msc` and `prefer-native` policies are explicit
developer opt-ins and are outside the release prerequisites.

ASPF is experimental. Distribute the tools and source separately from any user-owned
game. A local ad-hoc image is for testing. Public distribution requires a Developer ID
Application signature, a notarized and stapled DMG, and the matching source.

## Build and sign

Use a clean, tagged checkout on an arm64 Mac with **`>= 64 GiB` RAM**, macOS 27, Xcode 27
(including Metal tools and the iPhoneOS SDK), Swift 6, Python 3, and **Blood `0.0.26`**
(`blood-0.0.26-macos-arm64.tar.gz`). Leave optional vgmstream inputs out of release checkouts.
The developer tools build the SDK (staging Blood's `3` binaries `bin/port-runner`,
`bin/port-factory`, `bin/d3d12-replay`, plus `lib/ios/libport_ios_host_ios.a` and
`lib/ios/libaspf_cryptokit.a` when iOS is included — the `9` Rust-only shader-kit/launcher tools
and `libport_loader.a` are retired to `legacy-rust`). The installed product runs its own CLI
without `blood`, Cargo, rustc, Python, or a source checkout. Apple developer tools are still needed
to link device apps and inspect Mach-O inputs.

```sh
scripts/audit_repo_hygiene.sh --doctor
(cd blood && blood --db /tmp/aspf-rel-check check --all-errors)
(cd blood && blood --db /tmp/aspf-rel-test test packages/port-factory)
swift test --package-path macos/ASPF
scripts/release_macos.sh --version 0.1.0 --build-runtime-sdk --allow-unsigned-dmg
(cd out/release && shasum -a 256 -c SHA256SUMS.txt)
```

For direct distribution, use a trusted release feed and your own identity.

```sh
scripts/release_macos.sh --version "$VERSION" --out-dir dist/release \
  --build-runtime-sdk --sign "$MACOS_DEVELOPER_ID" --notarize \
  --keychain-profile "$NOTARY_PROFILE" --release-url "$RELEASE_PAGE" \
  --update-url "$UPDATE_MANIFEST_URL"
```

Supply exactly one input. `--build-runtime-sdk` versions the SDK with the app and
includes iOS when installed. `--runtime-sdk DIR` copies a trusted prebuilt SDK,
preserving its version. `--app PATH` packages a pre-signed ASPF app of the requested
version unchanged. Its update feed must already be configured. For a separate
build number use `scripts/build_aspf_app.sh --version VERSION --build-number N`.
The plist stores the numeric version and the full SemVer including prerelease
identifiers in ASPFVersion.

The builder signs nested Mach-O tools first. Only port-runner gets
`com.apple.security.cs.allow-jit`. The UI has no Hardened Runtime exceptions.
Developer ID builds request Hardened Runtime and secure timestamps. Signing
changes the bytes, so the builder runs `port-factory sdk-refresh-manifest DIR`
on the staged trusted SDK before signing the UI executable and outer app.
Refresh recalculates sizes and SHA-256 digests while checking layout, ABI,
target and shader metadata. Never use refresh to accept an unknown download.
The final checks include strict deep signature verification, plist lint, SDK
verification, build path scanning and rejection of libmetalirconverter.dylib.

The release script archives Runtime without AppleDouble files, builds a compressed
drag-to-Applications DMG and signs the DMG. Notarization uses either the keychain
profile or APPLE_NOTARY_KEY_PATH, APPLE_NOTARY_KEY_ID and APPLE_NOTARY_ISSUER_ID.
It requires an Accepted response, staples the DMG, validates the ticket and runs
Gatekeeper assessment before hashing the final files. The ticket applies to the
DMG. Test separately downloaded SDK archives on a quarantined second Mac too.

## GitHub workflow

The release workflow runs on v-prefixed tags or manual dispatch. The version input
omits the v. Tags require all credentials. A manual run with notarize disabled
always creates a draft. The draft input also allows holding a notarized release.
Prerelease versions are flagged. Protect the tag namespace and limit access to
release secrets. Because building `port-runner` (`50.71 GiB` RSS) and `libport_ios_host_ios.a`
(`60.40 GiB` RSS, measured on `blood 0.0.25`) exceeds standard GitHub-hosted `macos-26` (`7 GiB` RAM), `.github/workflows/release.yml`
targets a high-RAM self-hosted Apple Silicon runner (`[self-hosted, macOS, ARM64]`, `>= 64 GiB`).
Confirm availability of `blood 0.0.26`, Xcode 27, and Metal tools before publication.

| GitHub secret | Value |
| --- | --- |
| MACOS_DEVELOPER_ID | Developer ID Application identity name or fingerprint |
| MACOS_DEVELOPER_ID_P12_BASE64 | Base64 PKCS#12 certificate and private key |
| MACOS_DEVELOPER_ID_PASSWORD | PKCS#12 password |
| APPLE_NOTARY_KEY_BASE64 | Base64 App Store Connect API private key |
| APPLE_NOTARY_KEY_ID | API key ID |
| APPLE_NOTARY_ISSUER_ID | API issuer UUID |

The workflow imports the certificate into a temporary keychain and writes the
notary key with mode 0600. Cleanup runs even after failure. Keep these materials
out of logs, source archives, artifacts and caches.

## License and source checklist

Read [the notices](../THIRD_PARTY_NOTICES.md) and [LGPL 2.1 §6](../LICENSE-LGPL-2.1).
Wine and ReactOS adaptations are linked statically. Provide equivalent access to
the exact corresponding library source, modifications, application source or
relinkable objects, and the data and scripts needed to rebuild. Preserve notices
and allow user modification and reverse engineering for debugging modifications.
The workflow attaches an archive of the matching commit, including `blood/workspace.blood`
and build scripts. Verify that it rebuilds before publishing. Keep the matching
source accessible wherever the binaries are mirrored. A checksum alone does
not satisfy these obligations.

To relink, use the release checkout at Runtime/sdk-manifest.json's git_commit.
Change the relevant library sources, run `scripts/build_runtime_sdk.sh --with-ios NewRuntime`
and use `scripts/build_aspf_app.sh --runtime-sdk NewRuntime --out out/ASPF.app`.
The SDK includes the static loader archives for linking new game hosts. Use your
own identity for device deployment. Review any additional dependencies before
redistributing modified builds.

Check LICENSE-LGPL-2.1, LICENSE-MIT, LICENSE-APACHE and THIRD_PARTY_NOTICES.md in
Runtime/licenses, Contents/Resources/Licenses in ASPF and macOS game apps, and
Licenses in iOS apps. SDK builds generate notices covering the Blood `0.0.26` toolchain and
`blood/packages/` `LGPL-2.1` / `THIRD_PARTY_NOTICES.md` entries via `scripts/runtime_notices.py`. Keep
store tools, Apple Metal Shader Converter, signing credentials and games out of
the release. Local game packaging does not grant redistribution rights.

## Update contract

`release-manifest.json` schema 1 records version, tag, published_at (UTC build
time), signed, notarized, min_macos, min_ios, release_url, dmg and runtime_sdk.
Each artifact has filename, url, size in bytes and SHA-256 in sha256. Runtime adds
sdk_version, shader_namespace and targets. It is null for a UI-only image.
GitHub tag URLs map to release downloads. Other release URLs should be the
directory serving the assets. SHA256SUMS.txt uses basenames.

```sh
port-factory check-updates --app-version 0.1.0 --manifest-file release-manifest.json --json
port-factory sdk-install-update --archive "$ARCHIVE" --sha256 "$TRUSTED_DIGEST" --json
```

Use the ASPF menu or Settings to check on demand. The CLI takes an HTTPS
`--manifest-url` or PORT_UPDATE_URL. The app passes its configured feed.
The schema-v1 response contains current versions, latest release metadata and
one of up_to_date, app_update_available, runtime_update_available,
both_updates_available, not_configured or unavailable. The last two indicate
a missing feed or failed fetch, including 404.

Download manually and check the digest against a trusted release. The installer
hashes a private snapshot, rejects links and paths outside Runtime, and verifies
the SDK with the installed CLI before publication. ABI-incompatible updates
require updating ASPF first. It renames the staged SDK into
`~/Library/Application Support/PortFactory/Runtime/<sdk_version>` or the exact
new directory given by `--dest`, then atomically switches the sibling `current`
symlink. Existing installations are preserved. In ASPF choose **Use This SDK**
to activate the verified directory or reset the custom SDK to return to the
bundled copy. The app never downloads or runs the archive automatically.

## Clean-machine checklist

1. Check the two hashes from the output directory and compare sizes, versions,
   signing flags and targets to the release JSON. Inspect the tar listing for
   AppleDouble files.
2. Mount the DMG with `hdiutil attach -nobrowse -readonly -mountpoint "$mount" "$dmg"`.
   Set an EXIT trap to detach it. Check the Applications link and notices, copy
   ASPF.app with ditto to a new directory, then detach before testing.
3. Run `codesign --verify --deep --strict`, inspect nested signatures and
   entitlements, lint Info.plist and look for checkout or home paths and MSC.
4. From a separate working directory run the copied Runtime/bin/port-factory
   under `env -i HOME="$fresh" PATH=/usr/bin:/bin:/usr/sbin:/sbin`. Confirm
   cargo and rustc are absent. Run sdk-verify, setup-check, offline store status,
   and check-updates with the same and an older app version. Review missing
   prerequisites separately from the command's success.
5. Require blocked/pe32 for a synthetic PE32. Convert a synthetic PE32+ with
   steam-convert --no-shaders and ios-bundle --target device --allow-adhoc
   --no-precompile-shaders. Verify licenses, bundle-verify --full and
   ios-verify --allow-adhoc. Repeat the checkout denial test below.
6. Reject the wrong digest without creating the destination. Install with the
   correct digest and verify current. Remove temporary copies and check hdiutil
   info for leftover mounts.

```sh
PORT_RUNTIME_SDK="$copied_app/Contents/Resources/Runtime" \
  (cd blood && blood --db /tmp/aspf-rel-sdk-test test packages/port-factory -k runtime_sdk)
```

## Evidence and external gates

| Check | State |
| --- | --- |
| License metadata, Swift contracts and local signing preflight | Verified locally |
| Ad-hoc 0.1.0 DMG | Mounted read-only, copied and detached on the build Mac. Hashes, signatures, entitlements, plist and path checks passed |
| Clean home with system PATH | SDK verification, dependency inventory and offline store status passed. No Cargo or rustc. Apple developer tools remained installed |
| Synthetic payloads | PE32 blocked. PE32+ macOS and ad-hoc iOS packages verified with all four notices. One static AOT module, no iPhone execution |
| Updates | Local manifest checks detected an older app. Wrong hash left no destination. Matching archive installed and verified through current |
| Developer ID, notary service, stapling and second-Mac Gatekeeper | Pending credentials and independent Mac |
| Hosted release workflow | Pending protected release run |
| Live Steam and Epic sign-in and acquisition | Pending accounts and owned games |
| Optional Apple MSC reference comparison | Requires an official signed package only for this comparison |
| Step 1 canaries and commercial compatibility matrix | Pending legally owned offline titles and gameplay checks |
| Step 5 execution | Pending signing profile and USB-connected iPhone |
| Apple7, Apple8 and Apple9 graphics coverage | Pending hardware matrix |
