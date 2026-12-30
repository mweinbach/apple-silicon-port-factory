#!/bin/sh
# Developer build only. Stages the Blood 0.0.26 Runtime SDK directory without
# shipping build scripts or Blood compiler stores.
#
# Optional prebuilt overrides (each must point to an executable arm64 binary):
#   PORT_RUNNER, PORT_FACTORY, D3D12_REPLAY
set -eu

usage() {
    echo "usage: $0 [--version SEMVER] [--with-ios|--without-ios] [--with-ios-sim] NEW_DIRECTORY" >&2
    exit 2
}

ios=auto
sim=no
version=
while [ "$#" -gt 0 ]; do
    case "$1" in
        --version)
            [ "$#" -ge 2 ] || usage
            version=$2
            shift
            ;;
        --with-ios) ios=yes ;;
        --without-ios) ios=no ;;
        --with-ios-sim) sim=yes ;;
        -h|--help) usage ;;
        *) break ;;
    esac
    shift
done
if [ "$#" != 1 ] || [ -z "$1" ] || [ "${1#--}" != "$1" ]; then
    usage
fi
if [ "$sim" = yes ]; then
    echo "error: --with-ios-sim is not yet supported; scripts/build_ios_staticlibs.sh currently builds only ios-arm64 core staticlibs (libport_ios_host_ios.a), not libport_ios_host_ios_sim.a" >&2
    exit 1
fi

abs_path() {
    case "$1" in
        /*) printf '%s\n' "$1" ;;
        *)  printf '%s/%s\n' "$PWD" "$1" ;;
    esac
}

dest=$(abs_path "$1")
prebuilt_runner=
prebuilt_factory=
prebuilt_replay=
[ -n "${PORT_RUNNER:-}" ] && prebuilt_runner=$(abs_path "$PORT_RUNNER")
[ -n "${PORT_FACTORY:-}" ] && prebuilt_factory=$(abs_path "$PORT_FACTORY")
[ -n "${D3D12_REPLAY:-}" ] && prebuilt_replay=$(abs_path "$D3D12_REPLAY")

if [ -e "$dest" ] || [ -L "$dest" ]; then
    echo "Choose a new directory" >&2
    exit 1
fi

mkdir -p "$(dirname "$dest")"
stage=$(mktemp -d "$(dirname "$dest")/.runtime.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT

CDPATH='' cd "$(dirname "$0")/.."
# blood 0.0.26 compiles package c_sources strictly from package.blood c_flags
# (ignoring CFLAGS/env), so embedded markers always carry blood-<CLI_VERSION>.
# Unset PORT_SHADER_BUILD so sdk-info and sdk-verify stay aligned with them.
unset PORT_RUNTIME_SDK BLOOD_DB PORT_SHADER_BUILD
BLOOD="${BLOOD:-blood}"

copy_prebuilt() {
    src=$1
    out=$2
    label=$3
    if [ ! -f "$src" ] || [ ! -x "$src" ]; then
        echo "error: $label='$src' is not an executable file" >&2
        exit 1
    fi
    cp -fL "$src" "$out"
    chmod 755 "$out"
}

require_blood() {
    if ! command -v "$BLOOD" >/dev/null 2>&1; then
        echo "error: '$BLOOD' not found on PATH; install blood 0.0.26 or pass PORT_RUNNER/PORT_FACTORY/D3D12_REPLAY" >&2
        exit 1
    fi
}

mkdir -p "$stage/bin"
export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-27.0}"

# Stage Blood's 3 macOS binaries, each built with its own isolated BLOOD_DB under $stage/.db-*.
if [ -n "$prebuilt_runner" ]; then
    copy_prebuilt "$prebuilt_runner" "$stage/bin/port-runner" PORT_RUNNER
else
    require_blood
    scripts/build_port_runner.sh --release --db "$stage/.db-runner" -o "$stage/bin/port-runner"
    chmod 755 "$stage/bin/port-runner"
    rm -rf "$stage/.db-runner"
fi

# `port-factory` and `d3d12-replay` share the identical `--release --opt s` profile
# and overlap on shader/DXIL/Metal packages, so reuse one isolated DB sequentially.
if [ -n "$prebuilt_factory" ]; then
    copy_prebuilt "$prebuilt_factory" "$stage/bin/port-factory" PORT_FACTORY
else
    require_blood
    (
        cd blood
        BLOOD_DB="$stage/.db-opt-s" "$BLOOD" --db "$stage/.db-opt-s" \
            build port_factory.main --release --opt s -o "$stage/bin/port-factory"
    )
    chmod 755 "$stage/bin/port-factory"
fi

if [ -n "$prebuilt_replay" ]; then
    copy_prebuilt "$prebuilt_replay" "$stage/bin/d3d12-replay" D3D12_REPLAY
else
    require_blood
    (
        cd blood
        BLOOD_DB="$stage/.db-opt-s" "$BLOOD" --db "$stage/.db-opt-s" \
            build d3d12_replay.main --release --opt s -o "$stage/bin/d3d12-replay"
    )
    chmod 755 "$stage/bin/d3d12-replay"
fi
rm -rf "$stage/.db-opt-s"

unset MACOSX_DEPLOYMENT_TARGET

if [ "$ios" = auto ] && xcrun --sdk iphoneos --show-sdk-path >/dev/null 2>&1; then
    ios=yes
fi
if [ "$ios" = yes ]; then
    require_blood
    scripts/build_ios_staticlibs.sh --core --core-pkg port-ios-host \
        --target ios-arm64 --opt s --out-dir "$stage/.ios-out"
    mkdir -p "$stage/lib/ios"
    cp -fL "$stage/.ios-out/libport_ios_host_ios.a" "$stage/lib/ios/libport_ios_host_ios.a"
    cp -fL "$stage/.ios-out/libaspf_cryptokit.a" "$stage/lib/ios/libaspf_cryptokit.a"
    rm -rf "$stage/.ios-out"
    # Native dependencies and the toolchain can supply their own DWARF.
    strip -S "$stage/lib/ios/libport_ios_host_ios.a" "$stage/lib/ios/libaspf_cryptokit.a"
fi

# Remove all staging stores/scratch directories before recording sdk-manifest.json.
rm -rf "$stage/.db-"* "$stage/.ios-out"

python3 -B - "$stage" "$version" <<'PY'
import hashlib, json, shutil, subprocess, sys
from pathlib import Path

sys.path.insert(0, "scripts")
from runtime_notices import append_notices


def regular(base, relative):
    file = base
    for name in Path(relative).parts:
        file /= name
        if file.is_symlink():
            raise ValueError(f"unexpected symlink at {file}")
    if not file.is_file() or file.stat().st_size == 0:
        raise ValueError(f"missing or empty file at {file}")
    return file


def digest(stream):
    h = hashlib.sha256()
    for block in iter(lambda: stream.read(1024 * 1024), b""):
        h.update(block)
    return h.hexdigest()


root = Path(sys.argv[1])


def copy(name, dest=None):
    out = root / (dest or name)
    out.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(regular(Path("."), name), out)


# Preserve the seven-column SDK interface, including Wine routing provenance.
# Keep only the compact catalog checked into the development workspace.
compat = root / "db/win32_apis.tsv"
compat.parent.mkdir(parents=True, exist_ok=True)
subprocess.run([sys.executable, "-B", "tools/win32_catalog.py", "expand", "--out", str(compat)], check=True)
for name in (
    "wine12_exports",
    "ops_x86_to_arm64",
    "isa_coverage",
    "shader_formats",
    "game_profiles",
    "compatibility",
    "stub_inventory",
):
    copy(f"db/{name}.tsv")
for name in subprocess.check_output(["git", "ls-files", "games/*/game.toml"], text=True).splitlines():
    rel = Path(name)
    if len(rel.parts) == 3 and rel.parent.name != "_template":
        copy(rel)
for rel in subprocess.check_output(["git", "ls-files", "ios/PortHost"], text=True).splitlines():
    copy(rel)
for name in ("LICENSE-LGPL-2.1", "LICENSE-APACHE", "LICENSE-MIT", "THIRD_PARTY_NOTICES.md"):
    copy(name, "licenses/" + name)

info = json.loads(
    subprocess.check_output([root / "bin/port-factory", "sdk-info", "--workspace", ".", "--json"])
)["data"]
if not info["shader_namespace"] or info["mode"] != "workspace":
    sys.exit("A local Metal toolchain and checkout are required to build Runtime")

manifest = {
    key: info[key]
    for key in (
        "sdk_version",
        "git_commit",
        "shader_namespace",
        "native_compiler_id",
        "metal_toolchain_id",
    )
}
if sys.argv[2]:
    manifest["sdk_version"] = sys.argv[2]

# `macos` is satisfied by `bin/port-runner` (no `lib/macos/libport_loader.a`).
targets = ["macos"]
lib_dir = root / "lib"
if lib_dir.is_dir():
    for entry in sorted(lib_dir.iterdir()):
        if entry.is_dir() and entry.name not in targets:
            targets.append(entry.name)
targets.sort()

manifest.update(
    schema_version=1,
    min_macos="27.0",
    min_ios="26.0",
    targets=targets,
    files={},
)
append_notices(root / "licenses/THIRD_PARTY_NOTICES.md", manifest["targets"])

for entry in sorted(root.rglob("*")):
    if entry.is_file():
        with entry.open("rb") as stream:
            manifest["files"][str(entry.relative_to(root))] = dict(
                size=entry.stat().st_size,
                sha256=digest(stream),
            )
(root / "sdk-manifest.json").write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n")
PY

"$stage/bin/port-factory" sdk-verify "$stage"
chmod 755 "$stage"
mv "$stage" "$dest"
trap - EXIT
