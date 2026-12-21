#!/bin/bash
# Local ad-hoc packages require explicit opt-in. Only notarize a Developer ID DMG.
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
source "$root/scripts/aspf_common.sh"
out=$root/out/release
identity=-
notarize=false
unsigned=false
version= mode= input= profile= release_url= update_url=
usage() {
    fail "Usage: $0 --version SEMVER (--app PATH | --runtime-sdk DIR | --build-runtime-sdk) [--out-dir DIR] [--sign IDENTITY | --allow-unsigned-dmg] [--notarize [--keychain-profile NAME]] [--release-url HTTPS] [--update-url HTTPS]"
}
while (( $# )); do
    case "$1" in
        --version) version=$2; shift ;;
        --out-dir) out=$2; shift ;;
        --sign) identity=$2; shift ;;
        --notarize) notarize=true ;;
        --keychain-profile) profile=$2; shift ;;
        --allow-unsigned-dmg) unsigned=true ;;
        --release-url) release_url=$2; shift ;;
        --update-url) update_url=$2; shift ;;
        --app|--runtime-sdk|--build-runtime-sdk)
            [[ -z "$mode" ]] || usage
            mode=$1
            if [[ "$mode" != --build-runtime-sdk ]]; then input=$2; shift; fi ;;
        *) usage ;;
    esac
    shift
done
[[ -n "$version" && -n "$mode" && -n "$identity" && -n "$out" ]] || usage
check_version "$version"
repo=https://github.com/mweinbach/apple-silicon-port-factory
release_url=${release_url:-$repo/releases/tag/v$version}
[[ "$release_url" == https://* ]] || usage
signed=false
if [[ "$identity" != - ]]; then signed=true; fi
if $notarize; then
    $signed || fail "Notarization requires a Developer ID Application identity"
    if [[ -n "$profile" ]]; then
        auth=(--keychain-profile "$profile")
    else
        [[ -f "${APPLE_NOTARY_KEY_PATH:-}" && -n "${APPLE_NOTARY_KEY_ID:-}" && -n "${APPLE_NOTARY_ISSUER_ID:-}" ]] ||
            fail "Missing notary credentials (keychain profile or Apple API key, key ID and issuer ID)"
        auth=(--key "$APPLE_NOTARY_KEY_PATH" --key-id "$APPLE_NOTARY_KEY_ID" --issuer "$APPLE_NOTARY_ISSUER_ID")
    fi
fi
if $signed; then
    security find-identity -v -p codesigning | grep -F "Developer ID Application:" | grep -F -- "$identity" >/dev/null ||
        fail "Developer ID Application signing identity unavailable"
else
    $unsigned || fail "Pass --allow-unsigned-dmg for local testing only"
fi
mkdir -p "$out"
out=$(cd "$out" && pwd)
stage=$(mktemp -d "$out/.release.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
image=$stage/image
mkdir "$image"
app=$image/ASPF.app
if [[ "$mode" == --app ]]; then
    [[ -d "$input" && ! -L "$input" ]] || usage
    ditto "$input" "$app"
else
    args=("$mode")
    if [[ "$mode" == --runtime-sdk ]]; then args+=("$input"); fi
    if [[ -n "$update_url" ]]; then args+=(--update-url "$update_url"); fi
    "$root/scripts/build_aspf_app.sh" "${args[@]}" --version "$version" --sign "$identity" --out "$app"
fi
reject_msc "$app"
plist=$app/Contents/Info.plist
[[ $(plutil -extract CFBundleIdentifier raw "$plist") == com.portfactory.ASPF &&
   $(plutil -extract ASPFVersion raw "$plist") == "$version" ]] || fail "Expected ASPF $version"
if $signed; then
    codesign -v -R='anchor apple generic and certificate leaf[field.1.2.840.113635.100.6.1.13] exists' "$app"
fi
verify_aspf "$app"
resources=$app/Contents/Resources
ln -s /Applications "$image/Applications"
cp "$resources/Licenses/"{LICENSE-LGPL-2.1,THIRD_PARTY_NOTICES.md} "$image/"
dmg=ASPF-$version-arm64.dmg
artifacts=("$dmg")
if [[ -d "$resources/Runtime" ]]; then
    archive=ASPF-Runtime-$version-arm64.tar.gz
    COPYFILE_DISABLE=1 tar -czf "$stage/$archive" -C "$resources" Runtime
    tar -tzf "$stage/$archive" > "$stage/files"
    if grep -E '(^|/)\._' "$stage/files"; then fail "AppleDouble in Runtime archive"; fi
    artifacts+=("$archive")
fi
hdiutil create -volname "ASPF $version" -srcfolder "$image" -ov -format UDZO "$stage/$dmg"
if $signed; then
    codesign --force --timestamp --sign "$identity" "$stage/$dmg"
    codesign --verify --strict "$stage/$dmg"
fi
if $notarize; then
    xcrun notarytool submit "$stage/$dmg" "${auth[@]}" --wait --output-format json > "$stage/notary.json"
    [[ $(plutil -extract status raw "$stage/notary.json") == Accepted ]] || fail "Apple did not accept this DMG"
    xcrun stapler staple "$stage/$dmg"
    xcrun stapler validate "$stage/$dmg"
    spctl -a -vv -t open --context context:primary-signature "$stage/$dmg"
fi
cd "$stage"
shasum -a 256 "${artifacts[@]}" > SHA256SUMS.txt
python3 - "$version" "$release_url" "$signed" "$notarize" <<'PY'
import datetime, json, sys
from pathlib import Path
version, page, signed, notarized = sys.argv[1:]
assets = []
for line in Path("SHA256SUMS.txt").read_text().splitlines():
    digest, name = line.split()
    url = page.replace("/releases/tag/", "/releases/download/").rstrip("/") + "/" + name
    assets.append(dict(filename=name, size=Path(name).stat().st_size, sha256=digest, url=url))
runtime = None
if len(assets) == 2:
    runtime = assets[1]
    sdk = json.loads(Path("image/ASPF.app/Contents/Resources/Runtime/sdk-manifest.json").read_text())
    runtime.update({k:sdk[k] for k in ("sdk_version", "shader_namespace", "targets")})
manifest = dict(schema_version=1, version=version, tag="v"+version,
    published_at=datetime.datetime.now(datetime.timezone.utc).isoformat(),
    signed=signed=="true", notarized=notarized=="true", min_macos="27.0", min_ios="26.0",
    release_url=page, dmg=assets[0], runtime_sdk=runtime)
Path("release-manifest.json").write_text(json.dumps(manifest, indent=2)+"\n")
PY
mv "${artifacts[@]}" SHA256SUMS.txt release-manifest.json "$out/"
echo "Release staged in $out"
