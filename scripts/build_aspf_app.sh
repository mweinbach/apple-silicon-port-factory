#!/bin/bash
set -euo pipefail
root=$(cd "$(dirname "$0")/.." && pwd)
source "$root/scripts/aspf_common.sh"
version=0.1.0
build_number=
update_url=
ios=auto
pkg=$root/macos/ASPF
out=$root/out/apps/ASPF.app
config=release
identity=-
sdk=
mode=
usage() {
    echo "Usage: $0 (--runtime-sdk DIR | --build-runtime-sdk | --skip-runtime) [--version SEMVER] [--build-number N] [--update-url HTTPS] [--no-ios] [--debug] [--out PATH.app] [--sign IDENTITY]" >&2
    exit 2
}
while (( $# )); do
    case "$1" in
        --out) out=$2; shift ;;
        --version) version=$2; shift ;;
        --build-number) build_number=$2; shift ;;
        --update-url) update_url=$2; shift ;;
        --no-ios) ios=no ;;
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
check_version "$version"
short=${version%%[-+]*}
build_number=${build_number:-$short}
[[ "$build_number" =~ ^[0-9]+([.][0-9]+){0,2}$ ]] || usage
[[ -z "$update_url" || "$update_url" == https://* ]] || usage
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
        flags=(--version "$version")
        if [[ "$ios" == no ]]; then
            flags+=(--without-ios)
        elif [[ -d "$(rustc --print target-libdir --target aarch64-apple-ios)" ]]; then
            flags+=(--with-ios)
        fi
        "$root/scripts/build_runtime_sdk.sh" "${flags[@]}" "$sdk"
    fi
    reject_msc "$sdk"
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
plist=$app/Contents/Info.plist
plutil -replace CFBundleShortVersionString -string "$short" "$plist"
plutil -replace CFBundleVersion -string "$build_number" "$plist"
plutil -insert ASPFVersion -string "$version" "$plist"
if [[ -n "$update_url" ]]; then plutil -insert ASPFUpdateURL -string "$update_url" "$plist"; fi
runtime=$resources/Runtime
license_root=$root
if [[ -d "$runtime" ]]; then license_root=$runtime/licenses; fi
mkdir -p "$resources/Licenses"
for name in "${licenses[@]}"; do cp "$license_root/$name" "$resources/Licenses/"; done
reject_msc "$app"
sign=(codesign --force --sign "$identity")
if [[ "$identity" != - ]]; then sign+=(--options runtime --timestamp); fi
if [[ -d "$runtime" ]]; then
    find "$runtime" -type f -print0 > "$stage/files"
    while IFS= read -r -d '' item; do
        case "$(file -b "$item")" in
            *Mach-O*executable*|*Mach-O*"dynamically linked shared library"*) ;;
            *) continue ;;
        esac
        if [[ "$item" == "$runtime/bin/port-runner" ]]; then
            "${sign[@]}" --entitlements "$pkg/Resources/Runner.entitlements" "$item"
        else
            "${sign[@]}" "$item"
        fi
        codesign --verify --strict "$item"
    done < "$stage/files"
    "$runtime/bin/port-factory" sdk-refresh-manifest "$runtime" --json
fi
"${sign[@]}" --entitlements "$pkg/Resources/ASPF.entitlements" "$app/Contents/MacOS/ASPF"
"${sign[@]}" --entitlements "$pkg/Resources/ASPF.entitlements" "$app"
verify_aspf "$app"
swift "$pkg/Scripts/publish.swift" "$app" "$out"
echo "Built $out"
