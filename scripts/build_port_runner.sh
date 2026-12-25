#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
# Build the four Stage 2 staticlib wave shards (wave4, wave5a, wave5b, wave5c)
# sequentially into blood/packages/port-runner/prebuilt/, then build (or test)
# port-runner.
set -euo pipefail

BLOOD="${BLOOD:-blood}"
REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BLOOD_DIR="$REPO_ROOT/blood"
PREBUILT_DIR="$BLOOD_DIR/packages/port-runner/prebuilt"

PROFILE="--dev"
OPT_LEVEL=""
LTO_MODE=""
OUT_PATH=""
SELF_PROFILE=0
SHARDS_ONLY=0
RUN_TEST=0
DB_DIR=""
EXTRA_ARGS=()
HAS_TEST_TARGET=0

usage() {
    cat <<'EOF'
Usage: scripts/build_port_runner.sh [OPTIONS] [-- EXTRA_BLOOD_ARGS...]

Build win32-wave4, win32-wave5a, win32-wave5b, and win32-wave5c sequentially as
static libraries into blood/packages/port-runner/prebuilt/, remove stale
libwave*.dylib files, and then build (or test) port-runner.

Options:
  --dev           Build in dev profile (default)
  --release       Build in release profile
  --opt N         Optimization level (0, 1, 2, 3, s, z)
  --lto MODE      LTO mode for port-runner (off, thin, full)
  -o, --out PATH  Output path for port-runner binary
  --shards-only   Build only the four wave staticlib shards and exit
  --test          Run `blood test` after building shards instead of `blood build`
  --self-profile  Pass --self-profile to blood invocations
  --db DIR        Override Blood store directory (forwarded to all invocations)
  -h, --help      Show this help message

Any additional flags are forwarded to the final `blood build` or `blood test`.
EOF
}

abs_path_from_cwd() {
    case "$1" in
        /*) printf '%s\n' "$1" ;;
        *)  printf '%s/%s\n' "$PWD" "$1" ;;
    esac
}

now_ms() {
    if command -v python3 >/dev/null 2>&1; then
        python3 -c 'import time; print(int(time.monotonic() * 1000))'
    else
        printf '%s000\n' "$(date +%s)"
    fi
}

fmt_elapsed() {
    local ms="$1"
    printf '%d.%02ds' "$((ms / 1000))" "$(((ms % 1000) / 10))"
}

while [ $# -gt 0 ]; do
    case "$1" in
        --dev)
            PROFILE="--dev"
            shift
            ;;
        --release)
            PROFILE="--release"
            shift
            ;;
        --shards-only)
            SHARDS_ONLY=1
            shift
            ;;
        --test)
            RUN_TEST=1
            shift
            ;;
        --self-profile)
            SELF_PROFILE=1
            shift
            ;;
        --opt)
            [ $# -ge 2 ] || { echo "error: --opt requires a value" >&2; exit 2; }
            OPT_LEVEL="$2"
            shift 2
            ;;
        --opt=*)
            OPT_LEVEL="${1#--opt=}"
            shift
            ;;
        --lto)
            [ $# -ge 2 ] || { echo "error: --lto requires a value" >&2; exit 2; }
            LTO_MODE="$2"
            shift 2
            ;;
        --lto=*)
            LTO_MODE="${1#--lto=}"
            shift
            ;;
        -o|--out)
            [ $# -ge 2 ] || { echo "error: $1 requires a value" >&2; exit 2; }
            OUT_PATH="$(abs_path_from_cwd "$2")"
            shift 2
            ;;
        -o=*|--out=*)
            OUT_PATH="$(abs_path_from_cwd "${1#*=}")"
            shift
            ;;
        --db)
            [ $# -ge 2 ] || { echo "error: --db requires a value" >&2; exit 2; }
            DB_DIR="$(abs_path_from_cwd "$2")"
            shift 2
            ;;
        --db=*)
            DB_DIR="$(abs_path_from_cwd "${1#--db=}")"
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        --)
            shift
            while [ $# -gt 0 ]; do
                EXTRA_ARGS+=("$1")
                shift
            done
            ;;
        -k|--timeout|--engine|--seed|--seeds|--fuzz|--replay|--trials|--shrink-probes|--slowest|--store-branch|--color|--format|--self-profile-trace|--target|--pgo|--emit|--emit-header|--rt-prefix|--state-type)
            [ $# -ge 2 ] || { echo "error: $1 requires a value" >&2; exit 2; }
            EXTRA_ARGS+=("$1" "$2")
            shift 2
            ;;
        -*)
            EXTRA_ARGS+=("$1")
            shift
            ;;
        *)
            HAS_TEST_TARGET=1
            EXTRA_ARGS+=("$1")
            shift
            ;;
    esac
done

mkdir -p "$PREBUILT_DIR"
# Darwin ld prefers .dylib over .a when both exist in the same search directory.
rm -f "$PREBUILT_DIR"/libwave*.dylib

GLOBAL_FLAGS=()
if [ -n "$DB_DIR" ]; then
    GLOBAL_FLAGS+=(--db "$DB_DIR")
fi
if [ "$SELF_PROFILE" -eq 1 ]; then
    GLOBAL_FLAGS+=(--self-profile)
fi

cd "$BLOOD_DIR"

SHARDS=(
    "win32-wave4:wave4"
    "win32-wave5a:wave5a"
    "win32-wave5b:wave5b"
    "win32-wave5c:wave5c"
)

# Build shards sequentially to avoid concurrent .blood store lock contention.
for spec in "${SHARDS[@]}"; do
    pkg="${spec%%:*}"
    pfx="${spec#*:}"
    out_a="$PREBUILT_DIR/lib${pfx}.a"
    cmd=("$BLOOD")
    if [ "${#GLOBAL_FLAGS[@]}" -gt 0 ]; then
        cmd+=("${GLOBAL_FLAGS[@]}")
    fi
    cmd+=(build "packages/${pkg}" --emit staticlib --rt-prefix "$pfx" "$PROFILE")
    if [ -n "$OPT_LEVEL" ]; then
        cmd+=(--opt "$OPT_LEVEL")
    fi
    cmd+=(-o "$out_a")
    echo "[build_port_runner] building ${pkg} (${pfx}, ${PROFILE#--}) -> prebuilt/lib${pfx}.a" >&2
    t0="$(now_ms)"
    "${cmd[@]}"
    t1="$(now_ms)"
    bytes="$(wc -c < "$out_a" | tr -d '[:space:]')"
    echo "[build_port_runner] built lib${pfx}.a (${bytes} bytes) in $(fmt_elapsed "$((t1 - t0))")" >&2
done

if [ "$SHARDS_ONLY" -eq 1 ]; then
    exit 0
fi

if [ "$RUN_TEST" -eq 1 ]; then
    cmd=("$BLOOD")
    if [ "${#GLOBAL_FLAGS[@]}" -gt 0 ]; then
        cmd+=("${GLOBAL_FLAGS[@]}")
    fi
    cmd+=(test)
    if [ "$HAS_TEST_TARGET" -eq 0 ]; then
        cmd+=(packages/port-runner)
    fi
    cmd+=("$PROFILE")
    if [ "${#EXTRA_ARGS[@]}" -gt 0 ]; then
        cmd+=("${EXTRA_ARGS[@]}")
    fi
    echo "[build_port_runner] running port-runner tests (${PROFILE#--})" >&2
    exec "${cmd[@]}"
fi

cmd=("$BLOOD")
if [ "${#GLOBAL_FLAGS[@]}" -gt 0 ]; then
    cmd+=("${GLOBAL_FLAGS[@]}")
fi
cmd+=(build port_runner.main "$PROFILE")
if [ -n "$OPT_LEVEL" ]; then
    cmd+=(--opt "$OPT_LEVEL")
fi
if [ -n "$LTO_MODE" ]; then
    cmd+=(--lto "$LTO_MODE")
fi
if [ -n "$OUT_PATH" ]; then
    cmd+=(-o "$OUT_PATH")
fi
if [ "${#EXTRA_ARGS[@]}" -gt 0 ]; then
    cmd+=("${EXTRA_ARGS[@]}")
fi
echo "[build_port_runner] building port_runner.main (${PROFILE#--})" >&2
t0="$(now_ms)"
"${cmd[@]}"
t1="$(now_ms)"
if [ -n "$OUT_PATH" ] && [ -f "$OUT_PATH" ]; then
    bytes="$(wc -c < "$OUT_PATH" | tr -d '[:space:]')"
    echo "[build_port_runner] built ${OUT_PATH} (${bytes} bytes) in $(fmt_elapsed "$((t1 - t0))")" >&2
else
    echo "[build_port_runner] built port_runner.main in $(fmt_elapsed "$((t1 - t0))")" >&2
fi
