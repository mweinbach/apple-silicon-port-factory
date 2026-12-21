#!/bin/bash
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
pkg=$root/macos/ASPF
out=$root/out/apps/ASPF.app
config=release
identity=-
sdk=
mode=
usage() {
    echo "Usage: $0 (--runtime-sdk DIR | --build-runtime-sdk | --skip-runtime) [--debug] [--out PATH.app] [--sign IDENTITY]" >&2
    exit 2
}
while (( $# )); do
    case "$1" in
        --out) out=$2; shift ;;
        --debug) config=debug ;;
        --sign) identity=$2; shift ;;
        --runtime-sdk|--build-runtime-sdk|--skip-runtime)
            [[ -z "$mode" ]] || usage
            mode=$1
            if [[ "$mode" == --runtime-sdk ]]; then sdk=$2; shift; fi ;;
        *) usage ;;
    esac
    shift
done
[[ -n "$mode" && "$out" == *.app && "$out" != -* && ! -L "$out" ]] || usage
if [[ -e "$out" ]]; then
    [[ $(plutil -extract CFBundleIdentifier raw "$out/Contents/Info.plist") == com.portfactory.ASPF ]] || usage
fi
mkdir -p "$(dirname "$out")"
stage=$(mktemp -d "$(dirname "$out")/.aspf.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
app=$stage/ASPF.app
resources=$app/Contents/Resources
mkdir -p "$app/Contents/MacOS" "$resources" "$stage/AppIcon.iconset"
if [[ "$mode" == --skip-runtime ]]; then
    echo "WARNING: UI-only build. Choose a Runtime SDK in Settings before use." >&2
else
    if [[ "$mode" == --build-runtime-sdk ]]; then
        sdk=$stage/Runtime
        "$root/scripts/build_runtime_sdk.sh" "$sdk"
    fi
    "$sdk/bin/port-factory" sdk-verify "$sdk" --json
    cp -cR "$sdk/." "$resources/Runtime" || {
        rm -rf "$resources/Runtime"
        cp -R "$sdk/." "$resources/Runtime"
    }
fi
build=(swift build --package-path "$pkg" -c "$config" --arch arm64)
"${build[@]}"
bin=$("${build[@]}" --show-bin-path)
cp "$bin/ASPF" "$app/Contents/MacOS/"
if codesign -d "$app/Contents/MacOS/ASPF" 2>/dev/null; then
    codesign --remove-signature "$app/Contents/MacOS/ASPF"
fi
strip -S "$app/Contents/MacOS/ASPF"
cp "$pkg/Resources/Info.plist" "$app/Contents/"
swift "$pkg/Scripts/generate_icon.swift" "$stage/AppIcon.iconset"
iconutil -c icns "$stage/AppIcon.iconset" -o "$resources/AppIcon.icns"
plutil -lint "$app/Contents/Info.plist"
if LC_ALL=C grep -raqF -e "$root/" -e "$HOME/" "$app"; then
    echo "Local build path in product. Rebuild the SDK with scripts/build_runtime_sdk.sh." >&2
    exit 1
fi
codesign --force --sign "$identity" "$app"
codesign --verify --deep --strict "$app"
swift "$pkg/Scripts/publish.swift" "$app" "$out"
echo "Built $out"
