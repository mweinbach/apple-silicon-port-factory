#!/bin/sh
# Build the Apple Silicon host tools together. Default packaging uses the
# checkout. For sealed apps, steam-convert --shader-kit can use these tools
# from a separate directory. Optional Vulkan builds contribute signed drivers
# and notices.
set -eu

usage() {
    echo "Usage: scripts/build_shader_kit.sh [--moltenvk NEW_BUILD_ROOT [--archives PREVIOUS_DOWNLOADS]] NEW_DIRECTORY"
}

if [ "$#" = 1 ] && [ "$1" = --help ]; then
    usage
    exit 0
fi
drivers=
archives=
if [ "${1:-}" = --moltenvk ] && [ "$#" -ge 3 ] && [ -n "$2" ]; then
    case "$2" in
        /*) drivers=$2 ;;
        *) drivers=$PWD/$2 ;;
    esac
    shift 2
    if [ "${1:-}" = --archives ] && [ "$#" -ge 3 ] && [ -n "$2" ]; then
        archives=$(CDPATH='' cd "$2" && pwd)
        shift 2
    fi
fi
if [ "$#" != 1 ] || [ -z "$1" ]; then
    usage >&2
    exit 2
fi
case "$1" in
    --*) usage >&2; exit 2 ;;
    /*) dest=$1 ;;
    *) dest=$PWD/$1 ;;
esac
if [ -e "$dest" ] || [ -L "$dest" ]; then
    echo "Output already exists. Choose a new directory for this build." >&2
    exit 1
fi

CDPATH='' cd "$(dirname "$0")/.."
if [ -n "$drivers" ]; then
    mkdir -p "$(dirname "$drivers")"
    mkdir "$drivers"
    build=crates/dxil-metal/tools/moltenvk/build.sh
    if [ -n "$archives" ]; then
        "$build" --archives "$archives" "$drivers/capture"
    else
        "$build" "$drivers/capture"
    fi
    "$build" --sealed --archives "$drivers/capture/downloads" "$drivers/sealed"
fi
host=aarch64-apple-darwin
# Match rustc's arm64 deployment floor for cc-rs as well. Without an
# explicit target native dependencies can inherit the build SDK version,
# even though the app links its static runner for macOS 27.
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-11.0}"
target=${CARGO_TARGET_DIR:-"$PWD/target"}
programs="port-factory port-game-launcher port-runner dxil-metald d3d12-replay vulkan-program vulkan-store"
examples="native-coverage standalone-coverage vulkan-coverage portable_selection shader_inputs"
set -- -p port-factory -p port-loader -p dxil-metal -p d3d12-metal -p d3d12-replay
for tool in $programs; do
    set -- "$@" --bin "$tool"
done
for tool in $examples; do
    set -- "$@" --example "$tool"
done
# Cargo may reuse outputs from another checkout with the same mtimes.
# Keep diagnostics on stderr while recording the machine-readable events.
audit=$(mktemp -d "${TMPDIR:-/tmp}/shader-kit.XXXXXXXX")
audit=$(CDPATH='' cd "$audit" && pwd)
trap 'rm -f "$audit/events" "$audit/hashes"; rmdir "$audit"' EXIT
cargo build --locked --release --target "$host" --target-dir "$target" \
    --message-format=json-render-diagnostics --lib "$@" > "$audit/events"

release=$target/$host/release
python3 -B tools/shader-promotion/compiler_build.py "$audit/events" "$release" \
    --programs $programs --examples $examples > "$audit/hashes"
python3 -B - "$release/libport_loader.a" <<'PY'
from pathlib import Path
import sys
sys.path.insert(0, "scripts")
from package_shader_kit import check_static_host
check_static_host(Path(sys.argv[1]))
PY
mkdir -p "$(dirname "$dest")"
mkdir "$dest"
for tool in $programs; do
    cp "$release/$tool" "$dest/"
done
for tool in $examples; do
    cp "$release/examples/$tool" "$dest/"
done
# macOS app builds link game-specific objects into this matching host.
cp "$release/libport_loader.a" "$dest/"
(cd "$dest" && shasum -a 256 -c "$audit/hashes")
set -- $programs $examples libport_loader.a
if [ -n "$drivers" ]; then
    for kind in capture sealed; do
        (cd "$drivers/$kind" && shasum -a 256 -c SHA256SUMS)
        # Keep notice generation outside the driver build. Its script digest
        # participates in MoltenVK's pipeline cache identity.
        python3 crates/dxil-metal/tools/moltenvk/notices.py "$drivers/$kind"
        mkdir -p "$dest/moltenvk/$kind"
        for file in libMoltenVK.dylib MoltenVK-notices.txt; do
            cp "$drivers/$kind/$file" "$dest/moltenvk/$kind/"
            set -- "$@" "moltenvk/$kind/$file"
        done
    done
fi
(
    cd "$dest"
    shasum -a 256 "$@" > SHA256SUMS
)
printf 'Built the shader kit in %s\n' "$dest"
