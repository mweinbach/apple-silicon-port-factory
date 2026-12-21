#!/bin/sh
# Developer build only. No build scripts or Cargo inputs ship in Runtime.
set -eu
ios=auto
sim=no
version=
while [ "$#" -gt 0 ]; do
    case "$1" in
        --version) version=$2; shift ;;
        --with-ios) ios=yes ;;
        --without-ios) ios=no ;;
        --with-ios-sim) sim=yes ;;
        *) break ;;
    esac
    shift
done
if [ "$#" != 1 ] || [ -z "$1" ] || [ "${1#--}" != "$1" ]; then
    echo "usage: $0 [--with-ios|--without-ios] [--with-ios-sim] NEW_DIRECTORY" >&2
    exit 2
fi
case "$1" in /*) dest=$1 ;; *) dest=$PWD/$1 ;; esac
if [ -e "$dest" ] || [ -L "$dest" ]; then echo "Choose a new directory" >&2; exit 1; fi
mkdir -p "$(dirname "$dest")"
stage=$(mktemp -d "$(dirname "$dest")/.runtime.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
CDPATH='' cd "$(dirname "$0")/.."
unset PORT_RUNTIME_SDK
# Keep local Cargo paths and DWARF out of the shipped tools and static libraries.
export CARGO_PROFILE_RELEASE_DEBUG=0
for platform in DARWIN IOS IOS_SIM; do
    key="CARGO_TARGET_AARCH64_APPLE_${platform}_RUSTFLAGS"
    export "$key=$(printenv "$key" || true) --remap-path-prefix=$HOME=/build --remap-path-prefix=$PWD=/src"
done
export MACOSX_DEPLOYMENT_TARGET=27.0
scripts/build_shader_kit.sh "$stage/bin"
mkdir -p "$stage/lib/macos"
mv "$stage/bin/libport_loader.a" "$stage/lib/macos/"
rm "$stage/bin/SHA256SUMS"
unset MACOSX_DEPLOYMENT_TARGET
if [ "$ios" = auto ] && [ -d "$(rustc --print target-libdir --target aarch64-apple-ios)" ]; then ios=yes; fi
build_ios() {
    IPHONEOS_DEPLOYMENT_TARGET=26.0 cargo build --locked --release --lib -p port-loader --no-default-features --target "aarch64-apple-$1"
    mkdir -p "$stage/lib/$1"
    cp "${CARGO_TARGET_DIR:-target}/aarch64-apple-$1/release/libport_loader.a" "$stage/lib/$1/"
}
if [ "$ios" = yes ]; then build_ios ios; fi
if [ "$sim" = yes ]; then build_ios ios-sim; fi
# Native dependencies and the toolchain can supply their own DWARF.
for archive in "$stage"/lib/*/libport_loader.a; do
    strip -S "$archive"
done
python3 -B - "$stage" "$version" <<'PY'
import json, shutil, subprocess, sys
from pathlib import Path
sys.path.insert(0, "scripts")
from package_shader_kit import digest, regular
from runtime_notices import append_notices

root = Path(sys.argv[1])
def copy(name, dest=None):
    out = root / (dest or name)
    out.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(regular(Path("."), name), out)

for name in ("win32_apis", "wine12_exports", "ops_x86_to_arm64", "isa_coverage",
             "shader_formats", "game_profiles", "compatibility", "stub_inventory"):
    copy(f"db/{name}.tsv")
for name in subprocess.check_output(["git", "ls-files", "games/*/game.toml"], text=True).splitlines():
    path = Path(name)
    if len(path.parts) == 3 and path.parent.name != "_template":
        copy(path)
for path in subprocess.check_output(["git", "ls-files", "ios/PortHost"], text=True).splitlines():
    copy(path)
for name in ("LICENSE-LGPL-2.1", "LICENSE-APACHE", "LICENSE-MIT", "THIRD_PARTY_NOTICES.md"):
    copy(name, "licenses/" + name)
info = json.loads(subprocess.check_output([root/"bin/port-factory", "sdk-info", "--workspace", ".", "--json"]))["data"]
if not info["shader_namespace"] or info["mode"] != "workspace":
    sys.exit("A local Metal toolchain and checkout are required to build Runtime")
manifest = {key: info[key] for key in ("sdk_version", "git_commit", "shader_namespace",
                                     "native_compiler_id", "metal_toolchain_id")}
if sys.argv[2]:
    manifest["sdk_version"] = sys.argv[2]
manifest.update(schema_version=1, min_macos="27.0", min_ios="26.0",
                targets=sorted(p.name for p in (root/"lib").iterdir()), files={})
append_notices(root/"licenses/THIRD_PARTY_NOTICES.md", manifest["targets"])
for path in sorted(root.rglob("*")):
    if path.is_file():
        with path.open("rb") as stream:
            manifest["files"][str(path.relative_to(root))] = dict(size=path.stat().st_size, sha256=digest(stream))
(root/"sdk-manifest.json").write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n")
PY
"$stage/bin/port-factory" sdk-verify "$stage"
chmod 755 "$stage"
mv "$stage" "$dest"
trap - EXIT
