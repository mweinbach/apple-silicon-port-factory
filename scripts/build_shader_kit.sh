#!/bin/sh
# Build the Apple Silicon host tools together. The review and packaging
# commands still use the source checkout. No game or converter is copied.
set -eu

usage() {
    echo "Usage: scripts/build_shader_kit.sh NEW_DIRECTORY"
}

if [ "$#" = 1 ] && [ "$1" = --help ]; then
    usage
    exit 0
fi
if [ "$#" != 1 ] || [ -z "$1" ]; then
    usage >&2
    exit 2
fi
case "$1" in
    /*) dest=$1 ;;
    *) dest=$PWD/$1 ;;
esac
if [ -e "$dest" ] || [ -L "$dest" ]; then
    echo "Output already exists. Choose a new directory for this build." >&2
    exit 1
fi

CDPATH='' cd "$(dirname "$0")/.."
host=aarch64-apple-darwin
target=${CARGO_TARGET_DIR:-"$PWD/target"}
programs="port-factory port-runner dxil-metald d3d12-replay vulkan-program vulkan-store"
examples="native-coverage standalone-coverage vulkan-coverage portable_selection shader_inputs"
set -- -p port-factory -p port-loader -p dxil-metal -p d3d12-metal -p d3d12-replay
for tool in $programs; do
    set -- "$@" --bin "$tool"
done
for tool in $examples; do
    set -- "$@" --example "$tool"
done
cargo build --locked --release --target "$host" --target-dir "$target" "$@"

release=$target/$host/release
mkdir -p "$(dirname "$dest")"
mkdir "$dest"
for tool in $programs; do
    cp "$release/$tool" "$dest/"
done
for tool in $examples; do
    cp "$release/examples/$tool" "$dest/"
done
(
    cd "$dest"
    shasum -a 256 $programs $examples > SHA256SUMS
)
printf 'Built the shader kit in %s\n' "$dest"
