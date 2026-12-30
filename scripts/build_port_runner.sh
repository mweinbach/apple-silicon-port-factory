#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
# Build the 19 Stage-3 Win32 domain staticlib shards declared in
# blood/data/win32_shards.json into blood/packages/port-runner/prebuilt/ (or a
# custom output directory when --shards-only is used), emitting minimal C stub
# archives for omitted domain shards, then build (or test) port-runner.
set -euo pipefail

BLOOD="${BLOOD:-blood}"
REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BLOOD_DIR="$REPO_ROOT/blood"
PREBUILT_DIR="$BLOOD_DIR/packages/port-runner/prebuilt"
SHARDS_MANIFEST="$BLOOD_DIR/data/win32_shards.json"

PROFILE="--dev"
OPT_LEVEL=""
LTO_MODE=""
OUT_PATH=""
SHARDS_OUT_DIR=""
SELF_PROFILE=0
SHARDS_ONLY=0
REBUILD_SHARDS=0
SKIP_SHARDS=0
RUN_TEST=0
DB_DIR=""
STORE_BRANCH="main"
DOMAIN_SHARDS=1
DLL_PROFILE=""
SHARDS_SPEC=""
FOR_GAME=""
FOR_GAME_MANIFEST=""
SHARD_OPT="s"
SHARD_LTO=""
SHARD_LTO_SET=0
SHARD_JOBS=4
TARGET="macos-arm64"
TARGET_SET=0
EXTRA_ARGS=()
HAS_TEST_TARGET=0
WORK_TMP=""
CLANG_SHIM_TMP=""

usage() {
    cat <<'EOF'
Usage: scripts/build_port_runner.sh [OPTIONS] [-- EXTRA_BLOOD_ARGS...]

By default, builds all 19 Stage-3 domain shards declared in
blood/data/win32_shards.json into blood/packages/port-runner/prebuilt/
(emitting minimal C stub archives for any omitted domain shards when
--dll-profile or --shards-spec is supplied), removes stale .dylib files, and
then builds (or tests) port-runner.

Options:
  --dev                        Build in dev profile (default)
  --release                    Build in release profile
  --opt N                      Optimization level for port-runner (0, 1, 2, 3, s, z)
  --lto MODE                   LTO mode for port-runner (off, thin, full)
  -o, --out PATH               Output path for port-runner binary (or shard dir with --shards-only)
  --shards-only                Build only the staticlib shards and exit
  --shards-out DIR             Output directory for shard .a archives (default: port-runner/prebuilt)
  --rebuild-shards             Force rebuilding all selected shards, stubs, and CryptoKit (ignore stamps)
  --skip-shards                Reuse already-staged shard/CryptoKit .a archives without rebuilding
  --domain-shards              Build the 19 Stage-3 domain shards (default; kept for compatibility)
  --dll-profile MODE           Select domain shards: universal | minimal | shards:<csv>
  --shards-spec JSON           Select domain shards from a JSON file ({"shards":[...]} or [...])
  --for-game DIR               Scan a game install via tools/plan_game_shards.py to select required shards
  --for-game-manifest TOML     Optional game.toml manifest passed to tools/plan_game_shards.py (also --manifest)
  --shards-manifest JSON       Override blood/data/win32_shards.json
  --shard-opt N                Optimization level for domain shards (0, 1, 2, 3, s, z; default: s)
  --shard-lto MODE             LTO mode for domain shards (off, thin, full; default: thin for --release, off for --dev)
  --shard-jobs N               Parallel worker count for domain shards using isolated --db clones (default: 4)
  --target TRIPLE              Target triple: macos-arm64 | ios-arm64 (default: macos-arm64)
  --test                       Run `blood test` after building shards instead of `blood build`
  --self-profile               Pass --self-profile to blood invocations
  --db DIR                     Override Blood store directory
  -h, --help                   Show this help message

Any additional flags are forwarded to the final `blood build` or `blood test`.
EOF
}

cleanup() {
    local rc=$?
    if [ -n "$WORK_TMP" ] && [ -d "$WORK_TMP" ]; then
        rm -rf "$WORK_TMP" || true
    fi
    if [ -n "$CLANG_SHIM_TMP" ] && [ -d "$CLANG_SHIM_TMP" ]; then
        rm -rf "$CLANG_SHIM_TMP" || true
    fi
    return "$rc"
}
trap cleanup EXIT

abs_path_from_cwd() {
    case "$1" in
        /*) printf '%s\n' "$1" ;;
        *)  printf '%s/%s\n' "$PWD" "$1" ;;
    esac
}

now_ms() {
    if command -v python3 >/dev/null 2>&1; then
        # Avoid time.monotonic(): Apple /usr/bin/python3 (3.9.6) resets its epoch
        # per subprocess (~4-10 ms), collapsing elapsed deltas to 0.00s.
        python3 -c 'import time
try:
    print(time.clock_gettime_ns(time.CLOCK_MONOTONIC) // 1000000)
except (AttributeError, OSError):
    print(int(time.time() * 1000))'
    else
        printf '%s000\n' "$(date +%s)"
    fi
}

fmt_elapsed() {
    local ms="$1"
    if [ "$ms" -lt 0 ]; then
        ms=0
    fi
    printf '%d.%02ds' "$((ms / 1000))" "$(((ms % 1000) / 10))"
}

host_cpu_count() {
    local n=""
    if command -v sysctl >/dev/null 2>&1; then
        n="$(sysctl -n hw.ncpu 2>/dev/null || true)"
    fi
    if [ -z "$n" ] && command -v nproc >/dev/null 2>&1; then
        n="$(nproc 2>/dev/null || true)"
    fi
    if [ -z "$n" ] && command -v getconf >/dev/null 2>&1; then
        n="$(getconf _NPROCESSORS_ONLN 2>/dev/null || true)"
    fi
    if ! printf '%s' "$n" | grep -qE '^[1-9][0-9]*$'; then
        n=4
    fi
    printf '%s\n' "$n"
}

maybe_raise_blood_cache_cap() {
    # Respect explicit caller settings. Blood's default 10 GiB shared cache cap
    # thrashes mid-build on 19-shard port-runner builds.
    if [ -n "${BLOOD_CACHE_MAX_GB:-}" ]; then
        return 0
    fi
    local cache_probe="${XDG_CACHE_HOME:-${HOME:-/tmp}}"
    while [ ! -d "$cache_probe" ] && [ "$cache_probe" != "/" ]; do
        cache_probe="$(dirname "$cache_probe")"
    done
    local avail_kb=""
    avail_kb="$(df -Pk "$cache_probe" 2>/dev/null | awk 'NR==2 {print $4}' || true)"
    if printf '%s' "$avail_kb" | grep -qE '^[0-9]+$' && [ "$avail_kb" -ge 67108864 ]; then
        export BLOOD_CACHE_MAX_GB=32
    fi
}

write_stamp() {
    local out_file="$1"
    local stamp="$2"
    local stamp_file
    stamp_file="$(dirname "$out_file")/.$(basename "$out_file").stamp"
    local tmp_stamp="${stamp_file}.tmp.$$.${BASHPID:-0}"
    printf '%s\n' "$stamp" > "$tmp_stamp"
    mv -f "$tmp_stamp" "$stamp_file"
}

validate_opt() {
    case "$1" in
        0|1|2|3|s|z) ;;
        *) echo "error: invalid optimization level '$1' (expected 0, 1, 2, 3, s, or z)" >&2; exit 2 ;;
    esac
}

validate_lto() {
    case "$1" in
        off|thin|full) ;;
        *) echo "error: invalid LTO mode '$1' (expected off, thin, or full)" >&2; exit 2 ;;
    esac
}

clang_has_sibling_liblto() {
    local bin="$1"
    local dir real_bin real_dir
    dir="$(cd "$(dirname "$bin")" 2>/dev/null && pwd -P)" || return 1
    if [ -e "$dir/../lib/libLTO.dylib" ]; then
        return 0
    fi
    if [ -L "$bin" ] && command -v readlink >/dev/null 2>&1; then
        real_bin="$(readlink -f "$bin" 2>/dev/null || true)"
        if [ -n "$real_bin" ]; then
            real_dir="$(cd "$(dirname "$real_bin")" 2>/dev/null && pwd -P)" || return 1
            [ -e "$real_dir/../lib/libLTO.dylib" ] && return 0
        fi
    fi
    return 1
}

ensure_darwin_clang_lto() {
    [ "$(uname -s)" = "Darwin" ] || return 0
    # Respect explicit caller compiler overrides.
    if [ -n "${CC:-}" ] || [ -n "${BLOOD_CC:-}" ]; then
        return 0
    fi
    local cur_clang
    cur_clang="$(command -v clang 2>/dev/null || true)"
    [ -n "$cur_clang" ] || return 0
    # /usr/bin/clang is Apple's xcrun shim (injects SDKROOT and resolves Xcode/CLT libLTO.dylib).
    if [ "$cur_clang" = "/usr/bin/clang" ] || clang_has_sibling_liblto "$cur_clang"; then
        return 0
    fi
    local xcrun_clang="" fallback_clang=""
    xcrun_clang="$(xcrun -f clang 2>/dev/null || true)"
    # Prefer /usr/bin/clang when xcrun resolves a toolchain clang with libLTO.dylib so
    # callers without SDKROOT still find macOS SDK headers automatically.
    if [ -x /usr/bin/clang ] && [ -n "$xcrun_clang" ] && clang_has_sibling_liblto "$xcrun_clang"; then
        fallback_clang="/usr/bin/clang"
    elif [ -n "$xcrun_clang" ] && [ -x "$xcrun_clang" ] && clang_has_sibling_liblto "$xcrun_clang"; then
        fallback_clang="$xcrun_clang"
    elif [ -x /usr/bin/clang ]; then
        fallback_clang="/usr/bin/clang"
    else
        return 0
    fi
    # Isolate the fallback clang in a single-binary temp shim dir instead of
    # hoisting all of /usr/bin ahead of caller tools such as python3.
    if [ -z "$CLANG_SHIM_TMP" ]; then
        CLANG_SHIM_TMP="$(mktemp -d "${TMPDIR:-/tmp}/port_clang_shim.XXXXXX")"
    fi
    ln -sf "$fallback_clang" "$CLANG_SHIM_TMP/clang"
    local cur_dir new_path="" entry entry_norm inserted=0
    cur_dir="$(dirname "$cur_clang")"
    cur_dir="${cur_dir%/}"
    local -a path_entries=()
    IFS=':' read -r -a path_entries <<< "${PATH:-}"
    for entry in "${path_entries[@]}"; do
        entry_norm="${entry%/}"
        if [ "$entry_norm" = "$CLANG_SHIM_TMP" ]; then
            continue
        fi
        if [ "$inserted" -eq 0 ] && [ "$entry_norm" = "$cur_dir" ]; then
            new_path="${new_path:+$new_path:}$CLANG_SHIM_TMP"
            inserted=1
        fi
        if [ -z "$new_path" ]; then
            new_path="$entry"
        else
            new_path="$new_path:$entry"
        fi
    done
    if [ "$inserted" -eq 0 ]; then
        new_path="$CLANG_SHIM_TMP${PATH:+:$PATH}"
    fi
    export PATH="$new_path"
    export CC="$fallback_clang"
    export BLOOD_CC="$fallback_clang"
    hash -r 2>/dev/null || true
    echo "[build_port_runner] note: '$cur_clang' lacks sibling ../lib/libLTO.dylib; using '$fallback_clang' (set CC or BLOOD_CC to override)" >&2
}

write_stub_source() {
    local stub_c="$WORK_TMP/shard_stub.c"
    if [ ! -f "$stub_c" ]; then
        cat <<'EOF' > "$stub_c"
// SPDX-License-Identifier: MIT OR Apache-2.0
#include <stdint.h>
#define CAT2(a, b) a##_##b
#define FN(p, n) CAT2(p, n)
int32_t FN(PFX, thread_enter)(void) { return 0; }
void FN(PFX, thread_leave)(void) {}
int32_t FN(PFX, last_trap_code)(void) { return 0; }
const char *FN(PFX, last_trap_msg)(void) { return ""; }
int32_t FN(PFX, cdylib_last_trap)(void) { return 0; }
void FN(PFX, probe_bounds)(uint64_t *b, uint64_t *e) { if (b) *b = 0; if (e) *e = 0; }
void FN(PFX, set_host)(uint64_t fn, uint64_t sf, uint64_t st) { (void)fn; (void)sf; (void)st; }
uint64_t FN(PFX, create)(void) { return 1; }
uint32_t FN(PFX, export_count)(uint64_t h) { (void)h; return 0; }
int32_t FN(PFX, get_export)(uint64_t h, uint32_t i, uint64_t r, uint64_t s, uint32_t c) { (void)h; (void)i; (void)r; (void)s; (void)c; return -1; }
uint32_t FN(PFX, contains_va)(uint64_t h, uint64_t va) { (void)h; (void)va; return 0; }
int32_t FN(PFX, dispatch)(uint64_t h, uint64_t req, uint64_t rep) { (void)h; (void)req; (void)rep; return -1; }
void FN(PFX, destroy)(uint64_t h) { (void)h; }
EOF
    fi
}

build_stub_shard() {
    local pfx="$1"
    local out_a="$2"
    local stamp="${3:-}"
    write_stub_source
    local stub_c="$WORK_TMP/shard_stub.c"
    local stub_o="$WORK_TMP/stub_${pfx}.o"
    local tmp_a="$WORK_TMP/lib${pfx}.a.tmp.$$"
    if [ "$TARGET" = "ios-arm64" ]; then
        xcrun --sdk iphoneos clang -arch arm64 -miphoneos-version-min=17.0 -Os -Wall -Wextra -Werror \
            -c -DPFX="$pfx" "$stub_c" -o "$stub_o"
    else
        xcrun clang -arch arm64 -mmacosx-version-min=15.0 -Os -Wall -Wextra -Werror \
            -c -DPFX="$pfx" "$stub_c" -o "$stub_o"
    fi
    rm -f "$tmp_a"
    ar rcs "$tmp_a" "$stub_o"
    rm -f "$stub_o"
    mv -f "$tmp_a" "$out_a"
    if [ -n "$stamp" ]; then
        write_stamp "$out_a" "$stamp"
    fi
}

build_cryptokit_staticlib() {
    local out_dir="$1"
    local out_a="$out_dir/libaspf_cryptokit.a"
    local stamp_file="$out_dir/.libaspf_cryptokit.a.stamp"
    local ck_dir="$BLOOD_DIR/native/cryptokit"
    local sdk_name="macosx"
    local triple="arm64-apple-macos15.0"
    if [ "$TARGET" = "ios-arm64" ]; then
        sdk_name="iphoneos"
        triple="arm64-apple-ios17.4"
    fi
    local sdk_path swiftc_ver ck_stamp
    sdk_path="$(xcrun --sdk "$sdk_name" --show-sdk-path)"
    swiftc_ver="$(xcrun swiftc --version 2>/dev/null | head -n 1 || true)"
    ck_stamp="$(python3 -B - "$triple" "$sdk_path" "$swiftc_ver" "$ck_dir/aspf_cryptokit.swift" "$ck_dir/aspf_tls13.swift" <<'PY'
import hashlib, sys
h = hashlib.sha256()
h.update(b"cryptokit-v1\0")
for s in sys.argv[1:4]:
    h.update(s.encode("utf-8", "replace") + b"\0")
for fp in sys.argv[4:]:
    h.update(fp.encode("utf-8", "replace") + b"\0")
    with open(fp, "rb") as fh:
        h.update(fh.read())
    h.update(b"\0")
print(h.hexdigest())
PY
)"
    if [ "$REBUILD_SHARDS" -eq 0 ] && [ -s "$out_a" ] && [ -f "$stamp_file" ] && [ "$(cat "$stamp_file" 2>/dev/null || true)" = "$ck_stamp" ]; then
        rm -f "$out_dir/libaspf_cryptokit.dylib"
        echo "[build_port_runner] cached libaspf_cryptokit.a (${triple})" >&2
        return 0
    fi
    local tmp_dir="$WORK_TMP/cryptokit"
    mkdir -p "$tmp_dir"
    local obj="$tmp_dir/aspf_cryptokit.o"
    local t0 t1 bytes
    t0="$(now_ms)"
    xcrun swiftc -parse-as-library -whole-module-optimization -O \
        -module-name AspfCryptoKit \
        -target "$triple" -sdk "$sdk_path" \
        "$ck_dir/aspf_cryptokit.swift" "$ck_dir/aspf_tls13.swift" \
        -emit-object -o "$obj"
    rm -f "$out_a" "$out_dir/libaspf_cryptokit.dylib"
    xcrun ar rcs "$out_a" "$obj"
    rm -f "$obj"
    write_stamp "$out_a" "$ck_stamp"
    t1="$(now_ms)"
    bytes="$(wc -c < "$out_a" | tr -d '[:space:]')"
    echo "[build_port_runner] built libaspf_cryptokit.a (${bytes} bytes, ${triple}) in $(fmt_elapsed "$((t1 - t0))")" >&2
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
        --rebuild-shards)
            REBUILD_SHARDS=1
            shift
            ;;
        --skip-shards)
            SKIP_SHARDS=1
            shift
            ;;
        --domain-shards)
            DOMAIN_SHARDS=1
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
            validate_opt "$2"
            OPT_LEVEL="$2"
            shift 2
            ;;
        --opt=*)
            OPT_LEVEL="${1#--opt=}"
            validate_opt "$OPT_LEVEL"
            shift
            ;;
        --lto)
            [ $# -ge 2 ] || { echo "error: --lto requires a value" >&2; exit 2; }
            validate_lto "$2"
            LTO_MODE="$2"
            shift 2
            ;;
        --lto=*)
            LTO_MODE="${1#--lto=}"
            validate_lto "$LTO_MODE"
            shift
            ;;
        --shard-opt)
            [ $# -ge 2 ] || { echo "error: --shard-opt requires a value" >&2; exit 2; }
            validate_opt "$2"
            SHARD_OPT="$2"
            shift 2
            ;;
        --shard-opt=*)
            SHARD_OPT="${1#--shard-opt=}"
            validate_opt "$SHARD_OPT"
            shift
            ;;
        --shard-lto)
            [ $# -ge 2 ] || { echo "error: --shard-lto requires a value" >&2; exit 2; }
            validate_lto "$2"
            SHARD_LTO="$2"
            SHARD_LTO_SET=1
            shift 2
            ;;
        --shard-lto=*)
            SHARD_LTO="${1#--shard-lto=}"
            validate_lto "$SHARD_LTO"
            SHARD_LTO_SET=1
            shift
            ;;
        --shard-jobs)
            [ $# -ge 2 ] || { echo "error: --shard-jobs requires a value" >&2; exit 2; }
            SHARD_JOBS="$2"
            shift 2
            ;;
        --shard-jobs=*)
            SHARD_JOBS="${1#--shard-jobs=}"
            shift
            ;;
        --dll-profile)
            [ $# -ge 2 ] || { echo "error: --dll-profile requires a value" >&2; exit 2; }
            DLL_PROFILE="$2"
            DOMAIN_SHARDS=1
            shift 2
            ;;
        --dll-profile=*)
            DLL_PROFILE="${1#--dll-profile=}"
            DOMAIN_SHARDS=1
            shift
            ;;
        --shards-spec)
            [ $# -ge 2 ] || { echo "error: --shards-spec requires a value" >&2; exit 2; }
            SHARDS_SPEC="$(abs_path_from_cwd "$2")"
            DOMAIN_SHARDS=1
            shift 2
            ;;
        --shards-spec=*)
            SHARDS_SPEC="$(abs_path_from_cwd "${1#--shards-spec=}")"
            DOMAIN_SHARDS=1
            shift
            ;;
        --for-game)
            [ $# -ge 2 ] || { echo "error: --for-game requires a value" >&2; exit 2; }
            FOR_GAME="$(abs_path_from_cwd "$2")"
            DOMAIN_SHARDS=1
            shift 2
            ;;
        --for-game=*)
            FOR_GAME="$(abs_path_from_cwd "${1#--for-game=}")"
            DOMAIN_SHARDS=1
            shift
            ;;
        --for-game-manifest|--manifest)
            [ $# -ge 2 ] || { echo "error: $1 requires a value" >&2; exit 2; }
            FOR_GAME_MANIFEST="$(abs_path_from_cwd "$2")"
            shift 2
            ;;
        --for-game-manifest=*|--manifest=*)
            FOR_GAME_MANIFEST="$(abs_path_from_cwd "${1#*=}")"
            shift
            ;;
        --shards-manifest)
            [ $# -ge 2 ] || { echo "error: --shards-manifest requires a value" >&2; exit 2; }
            SHARDS_MANIFEST="$(abs_path_from_cwd "$2")"
            shift 2
            ;;
        --shards-manifest=*)
            SHARDS_MANIFEST="$(abs_path_from_cwd "${1#--shards-manifest=}")"
            shift
            ;;
        --shards-out)
            [ $# -ge 2 ] || { echo "error: --shards-out requires a value" >&2; exit 2; }
            SHARDS_OUT_DIR="$(abs_path_from_cwd "$2")"
            shift 2
            ;;
        --shards-out=*)
            SHARDS_OUT_DIR="$(abs_path_from_cwd "${1#--shards-out=}")"
            shift
            ;;
        --target)
            [ $# -ge 2 ] || { echo "error: --target requires a value" >&2; exit 2; }
            TARGET="$2"
            TARGET_SET=1
            shift 2
            ;;
        --target=*)
            TARGET="${1#--target=}"
            TARGET_SET=1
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
        --store-branch)
            [ $# -ge 2 ] || { echo "error: $1 requires a value" >&2; exit 2; }
            STORE_BRANCH="$2"
            EXTRA_ARGS+=("$1" "$2")
            shift 2
            ;;
        --store-branch=*)
            STORE_BRANCH="${1#--store-branch=}"
            EXTRA_ARGS+=("$1")
            shift
            ;;
        -k|--timeout|--engine|--seed|--seeds|--fuzz|--replay|--trials|--shrink-probes|--slowest|--color|--format|--self-profile-trace|--pgo|--emit|--emit-header|--rt-prefix|--state-type)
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

case "$TARGET" in
    macos-arm64|ios-arm64) ;;
    *) echo "error: unsupported --target '$TARGET' (expected macos-arm64 or ios-arm64)" >&2; exit 2 ;;
esac

if ! printf '%s' "$SHARD_JOBS" | grep -qE '^[1-9][0-9]*$'; then
    echo "error: --shard-jobs must be a positive integer (got '$SHARD_JOBS')" >&2
    exit 2
fi

if [ "$TARGET" = "ios-arm64" ] && [ "$SHARDS_ONLY" -eq 0 ]; then
    echo "error: --target ios-arm64 requires --shards-only (port_runner_cli.main executable links on macos-arm64)" >&2
    exit 2
fi

if [ "$SKIP_SHARDS" -eq 1 ] && [ "$SHARDS_ONLY" -eq 1 ]; then
    echo "error: --skip-shards cannot be combined with --shards-only" >&2
    exit 2
fi

if [ "$SKIP_SHARDS" -eq 1 ] && [ "$REBUILD_SHARDS" -eq 1 ]; then
    echo "error: --skip-shards cannot be combined with --rebuild-shards" >&2
    exit 2
fi

if [ -n "$FOR_GAME" ] && { [ -n "$DLL_PROFILE" ] || [ -n "$SHARDS_SPEC" ]; }; then
    echo "error: --for-game cannot be combined with --dll-profile or --shards-spec" >&2
    exit 2
fi

if [ -n "$FOR_GAME_MANIFEST" ] && [ -z "$FOR_GAME" ]; then
    echo "error: --for-game-manifest / --manifest requires --for-game" >&2
    exit 2
fi

if [ -n "$DLL_PROFILE" ] && [ -n "$SHARDS_SPEC" ]; then
    echo "error: pass either --dll-profile or --shards-spec, not both" >&2
    exit 2
fi

if [ "$SHARDS_ONLY" -eq 1 ] && [ -z "$SHARDS_OUT_DIR" ] && [ -n "$OUT_PATH" ]; then
    SHARDS_OUT_DIR="$OUT_PATH"
fi
if [ -z "$SHARDS_OUT_DIR" ]; then
    SHARDS_OUT_DIR="$PREBUILT_DIR"
fi

mkdir -p "$SHARDS_OUT_DIR"

if [ -z "$DB_DIR" ] && [ -n "${BLOOD_DB:-}" ]; then
    DB_DIR="$(abs_path_from_cwd "$BLOOD_DB")"
fi

if [ -n "$DB_DIR" ] && [ -f "$DB_DIR/k2-cache/checkout-root.${STORE_BRANCH}" ]; then
    recorded_root="$(cat "$DB_DIR/k2-cache/checkout-root.${STORE_BRANCH}")"
    if [ -n "$recorded_root" ]; then
        if [ -d "$recorded_root" ]; then
            recorded_root="$(cd "$recorded_root" && pwd -P)"
        fi
        actual_root="$(cd "$BLOOD_DIR" && pwd -P)"
        if [ "$recorded_root" != "$actual_root" ]; then
            echo "error: Blood store '$DB_DIR' is bound to checkout '$recorded_root', not '$actual_root' (use a distinct --db / BLOOD_DB per checkout path)" >&2
            exit 2
        fi
    fi
fi

GLOBAL_FLAGS=()
if [ -n "$DB_DIR" ]; then
    GLOBAL_FLAGS+=(--db "$DB_DIR")
fi
if [ "$SELF_PROFILE" -eq 1 ]; then
    GLOBAL_FLAGS+=(--self-profile)
fi

ensure_darwin_clang_lto
maybe_raise_blood_cache_cap

cd "$BLOOD_DIR"

if [ "$DOMAIN_SHARDS" -eq 1 ]; then
    if [ ! -f "$SHARDS_MANIFEST" ]; then
        echo "error: shard manifest not found: $SHARDS_MANIFEST" >&2
        exit 1
    fi
    if [ -n "$SHARDS_SPEC" ] && [ ! -f "$SHARDS_SPEC" ]; then
        echo "error: --shards-spec file not found: $SHARDS_SPEC" >&2
        exit 1
    fi
    if [ -n "$FOR_GAME" ] && [ ! -d "$FOR_GAME" ]; then
        echo "error: --for-game directory not found: $FOR_GAME" >&2
        exit 1
    fi
    if [ -n "$FOR_GAME_MANIFEST" ] && [ ! -f "$FOR_GAME_MANIFEST" ]; then
        echo "error: --for-game-manifest file not found: $FOR_GAME_MANIFEST" >&2
        exit 1
    fi
    if [ -z "$DLL_PROFILE" ] && [ -z "$SHARDS_SPEC" ] && [ -z "$FOR_GAME" ]; then
        DLL_PROFILE="universal"
    fi

    WORK_TMP="$(mktemp -d "${TMPDIR:-/tmp}/port_shards.XXXXXX")"

    if [ -n "$FOR_GAME" ]; then
        SHARDS_SPEC="$WORK_TMP/required_shards.json"
        plan_cmd=(python3 "$REPO_ROOT/tools/plan_game_shards.py" --game-dir "$FOR_GAME" --out "$SHARDS_SPEC")
        if [ -n "$FOR_GAME_MANIFEST" ]; then
            plan_cmd+=(--manifest "$FOR_GAME_MANIFEST")
        fi
        "${plan_cmd[@]}"
    fi

    PLAN_LINES="$(python3 - "$SHARDS_MANIFEST" "$DLL_PROFILE" "$SHARDS_SPEC" <<'PY'
import json, sys

manifest_p, profile, spec_p = sys.argv[1], sys.argv[2], sys.argv[3]
manifest = json.load(open(manifest_p, encoding="utf-8"))
shards = manifest["shards"]
alias = {}
for s in shards:
    pfx = s["rt_prefix"]
    alias[pfx] = pfx
    alias[s["domain"]] = pfx
    alias[s["package"]] = pfx
    alias[s["namespace"]] = pfx

def resolve_list(items):
    out = set()
    for raw in items:
        if isinstance(raw, dict):
            tok = raw.get("rt_prefix") or raw.get("package") or raw.get("domain") or ""
        else:
            tok = str(raw).strip()
        if not tok:
            continue
        if tok not in alias:
            sys.stderr.write(f"error: unknown domain shard '{tok}'\n")
            sys.exit(2)
        out.add(alias[tok])
    return out

if spec_p:
    doc = json.load(open(spec_p, encoding="utf-8"))
    if isinstance(doc, list):
        selected = resolve_list(doc)
    elif isinstance(doc, dict) and isinstance(doc.get("shards"), list):
        selected = resolve_list(doc["shards"])
    else:
        sys.stderr.write(f"error: {spec_p} must be a JSON array or object with 'shards' array\n")
        sys.exit(2)
elif profile == "universal":
    selected = {s["rt_prefix"] for s in shards}
elif profile == "minimal":
    selected = set()
elif profile.startswith("shards:"):
    csv = profile[len("shards:"):]
    selected = resolve_list(csv.split(",")) if csv.strip() else set()
else:
    sys.stderr.write(f"error: invalid --dll-profile '{profile}' (expected universal, minimal, or shards:<csv>)\n")
    sys.exit(2)

for s in shards:
    pfx = s["rt_prefix"]
    mode = "build" if pfx in selected else "stub"
    print(f"{mode}:{s['package']}:{pfx}")
PY
)"

    if [ "$SHARD_LTO_SET" -eq 0 ]; then
        if [ "$PROFILE" = "--release" ]; then
            SHARD_LTO="thin"
        else
            SHARD_LTO="off"
        fi
    fi

    if [ "$SKIP_SHARDS" -eq 1 ]; then
        missing_archives=()
        while IFS= read -r line; do
            [ -z "$line" ] && continue
            pfx="${line##*:}"
            if [ ! -s "$SHARDS_OUT_DIR/lib${pfx}.a" ]; then
                missing_archives+=("lib${pfx}.a")
            fi
        done <<< "$PLAN_LINES"
        if [ ! -s "$SHARDS_OUT_DIR/libaspf_cryptokit.a" ]; then
            missing_archives+=("libaspf_cryptokit.a")
        fi
        if [ "${#missing_archives[@]}" -gt 0 ]; then
            echo "error: --skip-shards requested but missing archive(s) in ${SHARDS_OUT_DIR}: ${missing_archives[*]}" >&2
            exit 1
        fi
        echo "[build_port_runner] skipping shard & CryptoKit staging (reusing existing archives in ${SHARDS_OUT_DIR})" >&2
    else
        # Remove any legacy Stage-2 archives or dylibs so stale artifacts never linger.
        rm -f "$SHARDS_OUT_DIR"/libwave4.* "$SHARDS_OUT_DIR"/libwave5a.* "$SHARDS_OUT_DIR"/libwave5b.* "$SHARDS_OUT_DIR"/libwave5c.*

        write_stub_source
        BLOOD_VER="$("$BLOOD" --version 2>/dev/null | head -n 1 || true)"
        if [ "$TARGET" = "ios-arm64" ]; then
            CLANG_VER="$(xcrun --sdk iphoneos clang --version 2>/dev/null | head -n 1 || true)"
        else
            CLANG_VER="$(xcrun clang --version 2>/dev/null | head -n 1 || true)"
        fi

        printf '%s\n' "$PLAN_LINES" > "$WORK_TMP/plan_lines.txt"
        STAMP_LINES="$(python3 -B - "$SHARDS_MANIFEST" "$BLOOD_DIR" "$SHARDS_OUT_DIR" "$WORK_TMP/shard_stub.c" \
            "$BLOOD_VER" "$CLANG_VER" "$TARGET" "$PROFILE" "$SHARD_OPT" "$SHARD_LTO" "$REBUILD_SHARDS" \
            "$WORK_TMP/plan_lines.txt" <<'PY'
import glob, hashlib, json, os, re, sys

(
    manifest_p, blood_dir, out_dir, stub_c_p,
    blood_ver, clang_ver, target, profile, shard_opt, shard_lto, rebuild_str,
    plan_file,
) = sys.argv[1:13]
rebuild = rebuild_str == "1"

manifest = json.load(open(manifest_p, encoding="utf-8"))
by_pfx = {s["rt_prefix"]: s for s in manifest["shards"]}
stub_bytes = open(stub_c_p, "rb").read()
ws_file = os.path.join(blood_dir, "workspace.blood")
ws_bytes = open(ws_file, "rb").read() if os.path.isfile(ws_file) else b""

dep_re = re.compile(r'Dep\s*\{\s*name:\s*"([^"]+)"')
name_re = re.compile(r'^\s*name:\s*"([^"]+)"', re.M)

pkgs = {}
dir_to_name = {}
for mf in sorted(glob.glob(os.path.join(blood_dir, "packages", "*", "package.blood"))):
    pdir = os.path.basename(os.path.dirname(mf))
    raw = open(mf, encoding="utf-8", errors="replace").read()
    no_c = "\n".join(l for l in raw.splitlines() if not l.lstrip().startswith("//"))
    nm = name_re.search(no_c)
    if not nm:
        continue
    pname = nm.group(1)
    pkgs[pname] = (pdir, dep_re.findall(no_c))
    dir_to_name[pdir] = pname

pkg_hash_cache = {}
def hash_package(pdir):
    if pdir in pkg_hash_cache:
        return pkg_hash_cache[pdir]
    h = hashlib.sha256()
    total_bytes = 0
    root_dir = os.path.join(blood_dir, "packages", pdir)
    for cur, dirs, files in os.walk(root_dir):
        dirs[:] = sorted(d for d in dirs if d not in (".blood", "prebuilt"))
        for fn in sorted(files):
            fp = os.path.join(cur, fn)
            if not os.path.isfile(fp):
                continue
            rel = os.path.relpath(fp, root_dir).replace("\\", "/")
            h.update(rel.encode("utf-8", "replace") + b"\0")
            try:
                with open(fp, "rb") as fh:
                    while True:
                        chunk = fh.read(1 << 20)
                        if not chunk:
                            break
                        h.update(chunk)
                        total_bytes += len(chunk)
            except OSError:
                h.update(b"<unreadable>")
            h.update(b"\0")
    res = (h.hexdigest(), total_bytes)
    pkg_hash_cache[pdir] = res
    return res

def read_stamp(out_a):
    sf = os.path.join(os.path.dirname(out_a), "." + os.path.basename(out_a) + ".stamp")
    try:
        return open(sf, encoding="utf-8").read().strip()
    except OSError:
        return ""

dirty_builds = []
for raw_line in open(plan_file, encoding="utf-8").read().splitlines():
    if not raw_line.strip():
        continue
    mode, pkg_dir, pfx = raw_line.split(":", 2)
    out_a = os.path.join(out_dir, f"lib{pfx}.a")
    has_out = os.path.isfile(out_a) and os.path.getsize(out_a) > 0
    if mode == "build":
        root_name = dir_to_name.get(pkg_dir, pkg_dir.replace("-", "_"))
        seen = set()
        stack = [root_name] if root_name in pkgs else []
        while stack:
            cur = stack.pop()
            if cur in seen or cur not in pkgs:
                continue
            seen.add(cur)
            stack.extend(pkgs[cur][1])
        closure_dirs = sorted({pkgs[n][0] for n in seen} | {pkg_dir})
        h = hashlib.sha256()
        h.update(b"shard-v1\0")
        for s in (blood_ver, target, profile, shard_opt, shard_lto, pkg_dir, pfx):
            h.update(s.encode("utf-8", "replace") + b"\0")
        h.update(json.dumps(by_pfx.get(pfx, {}), sort_keys=True).encode("utf-8") + b"\0")
        h.update(ws_bytes + b"\0")
        own_bytes = 0
        leaf_set = {p["pkg"] for p in by_pfx.get(pfx, {}).get("packages", [])} | {pkg_dir}
        for cd in closure_dirs:
            if not os.path.isdir(os.path.join(blood_dir, "packages", cd)):
                continue
            dig, sz = hash_package(cd)
            h.update(f"{cd}:{dig}\0".encode("utf-8"))
            if cd in leaf_set:
                own_bytes += sz
        stamp = h.hexdigest()
        if not rebuild and has_out and read_stamp(out_a) == stamp:
            print(f"SKIP:{pkg_dir}:{pfx}:{stamp}")
        else:
            dirty_builds.append((own_bytes, pkg_dir, pfx, stamp))
    else:
        h = hashlib.sha256()
        h.update(b"stub-v1\0")
        for s in (clang_ver, target, pfx):
            h.update(s.encode("utf-8", "replace") + b"\0")
        h.update(stub_bytes)
        stamp = h.hexdigest()
        if not rebuild and has_out and read_stamp(out_a) == stamp:
            print(f"SKIP_STUB:{pfx}:{stamp}")
        else:
            print(f"STUB:{pfx}:{stamp}")

# Longest-processing-time-first heuristic: schedule largest shards first.
dirty_builds.sort(key=lambda item: (-item[0], item[1]))
for _, pkg_dir, pfx, stamp in dirty_builds:
    print(f"BUILD:{pkg_dir}:{pfx}:{stamp}")
PY
)"

        BUILD_SPECS=()
        STUB_SPECS=()
        CACHED_BUILD_COUNT=0
        CACHED_STUB_COUNT=0
        while IFS= read -r line; do
            [ -z "$line" ] && continue
            case "$line" in
                BUILD:*)
                    rest="${line#BUILD:}"
                    pkg="${rest%%:*}"
                    rest="${rest#*:}"
                    pfx="${rest%%:*}"
                    stamp="${rest#*:}"
                    rm -f "$SHARDS_OUT_DIR/lib${pfx}.dylib"
                    BUILD_SPECS+=("${pkg}:${pfx}:${stamp}")
                    ;;
                SKIP:*)
                    rest="${line#SKIP:}"
                    rest="${rest#*:}"
                    pfx="${rest%%:*}"
                    rm -f "$SHARDS_OUT_DIR/lib${pfx}.dylib"
                    CACHED_BUILD_COUNT=$((CACHED_BUILD_COUNT + 1))
                    ;;
                STUB:*)
                    rest="${line#STUB:}"
                    pfx="${rest%%:*}"
                    stamp="${rest#*:}"
                    rm -f "$SHARDS_OUT_DIR/lib${pfx}.dylib"
                    STUB_SPECS+=("${pfx}:${stamp}")
                    ;;
                SKIP_STUB:*)
                    rest="${line#SKIP_STUB:}"
                    pfx="${rest%%:*}"
                    rm -f "$SHARDS_OUT_DIR/lib${pfx}.dylib"
                    CACHED_STUB_COUNT=$((CACHED_STUB_COUNT + 1))
                    ;;
            esac
        done <<< "$STAMP_LINES"

        echo "[build_port_runner] domain shards (${TARGET}, ${PROFILE#--}, opt=${SHARD_OPT}${SHARD_LTO:+, lto=$SHARD_LTO}): build=${#BUILD_SPECS[@]}, cached=${CACHED_BUILD_COUNT}, stub=${#STUB_SPECS[@]}, stub_cached=${CACHED_STUB_COUNT}, jobs=${SHARD_JOBS} -> ${SHARDS_OUT_DIR}" >&2

        build_one_domain_shard() {
            local db_override="$1"
            local jobs_override="$2"
            local pkg="$3"
            local pfx="$4"
            local stamp="$5"
            local out_a="$SHARDS_OUT_DIR/lib${pfx}.a"
            local tmp_a="$WORK_TMP/lib${pfx}.a.tmp"
            local effective_db="$DB_DIR"
            if [ -n "$db_override" ]; then
                effective_db="$db_override"
            fi
            local cmd=("$BLOOD")
            if [ -n "$effective_db" ]; then
                cmd+=(--db "$effective_db")
            fi
            if [ "$SELF_PROFILE" -eq 1 ]; then
                cmd+=(--self-profile)
            fi
            cmd+=(build "packages/${pkg}" --emit staticlib --rt-prefix "$pfx" "$PROFILE" --opt "$SHARD_OPT")
            if [ -n "$SHARD_LTO" ]; then
                cmd+=(--lto "$SHARD_LTO")
            fi
            if [ "$TARGET" = "ios-arm64" ]; then
                cmd+=(--target ios-arm64)
            fi
            cmd+=(-o "$tmp_a")
            rm -f "$tmp_a"
            local t0 t1 bytes
            t0="$(now_ms)"
            if [ -n "$effective_db" ] && [ -n "$jobs_override" ]; then
                BLOOD_DB="$effective_db" BLOOD_JOBS="$jobs_override" "${cmd[@]}"
            elif [ -n "$effective_db" ]; then
                BLOOD_DB="$effective_db" "${cmd[@]}"
            elif [ -n "$jobs_override" ]; then
                BLOOD_JOBS="$jobs_override" "${cmd[@]}"
            else
                "${cmd[@]}"
            fi
            mv -f "$tmp_a" "$out_a"
            if [ -n "$stamp" ]; then
                write_stamp "$out_a" "$stamp"
            fi
            t1="$(now_ms)"
            bytes="$(wc -c < "$out_a" | tr -d '[:space:]')"
            echo "[build_port_runner] built lib${pfx}.a (${bytes} bytes) in $(fmt_elapsed "$((t1 - t0))")" >&2
        }

        pop_queue_item() {
            local qfile="$1"
            local lockfile="$2"
            local outvar="$3"
            local item=""
            item="$(python3 -B - "$qfile" "$lockfile" <<'PY'
import fcntl, sys

qfile, lockfile = sys.argv[1], sys.argv[2]
with open(lockfile, "a+", encoding="utf-8") as lf:
    fcntl.flock(lf.fileno(), fcntl.LOCK_EX)
    try:
        with open(qfile, "r+", encoding="utf-8") as qf:
            lines = qf.readlines()
            if lines:
                sys.stdout.write(lines[0].rstrip("\r\n"))
                qf.seek(0)
                qf.writelines(lines[1:])
                qf.truncate()
                qf.flush()
    except FileNotFoundError:
        pass
PY
)"
            eval "${outvar}=\"\$item\""
        }

        if [ "${#BUILD_SPECS[@]}" -gt 0 ]; then
            if [ "$SHARD_JOBS" -gt 1 ] && [ "${#BUILD_SPECS[@]}" -gt 1 ]; then
                # Warm the single base store sequentially for only the dirty shards so
                # isolated per-worker CoW store clones share synced verdicts with zero contention.
                warm_pkgs=()
                for spec in "${BUILD_SPECS[@]}"; do
                    warm_pkgs+=("packages/${spec%%:*}")
                done
                warm_cmd=("$BLOOD")
                if [ "${#GLOBAL_FLAGS[@]}" -gt 0 ]; then
                    warm_cmd+=("${GLOBAL_FLAGS[@]}")
                fi
                warm_cmd+=(check "${warm_pkgs[@]}")
                echo "[build_port_runner] warming Blood store before ${SHARD_JOBS}-way parallel shard builds (${#BUILD_SPECS[@]} shard(s))" >&2
                if [ -n "$DB_DIR" ]; then
                    BLOOD_DB="$DB_DIR" "${warm_cmd[@]}"
                else
                    "${warm_cmd[@]}"
                fi

                base_db=""
                if [ -n "$DB_DIR" ]; then
                    base_db="$DB_DIR"
                elif [ -n "${BLOOD_DB:-}" ]; then
                    base_db="$BLOOD_DB"
                elif [ -d "$BLOOD_DIR/.blood/store" ]; then
                    base_db="$BLOOD_DIR/.blood/store"
                elif [ -d "$BLOOD_DIR/.blood/store-main" ]; then
                    base_db="$BLOOD_DIR/.blood/store-main"
                fi

                if [ -z "$base_db" ] || [ ! -d "$base_db" ]; then
                    echo "[build_port_runner] warning: could not locate warmed store; falling back to --shard-jobs 1" >&2
                    SHARD_JOBS=1
                else
                    n_workers="$SHARD_JOBS"
                    if [ "$n_workers" -gt "${#BUILD_SPECS[@]}" ]; then
                        n_workers="${#BUILD_SPECS[@]}"
                    fi
                    worker_blood_jobs=""
                    if [ -z "${BLOOD_JOBS:-}" ]; then
                        ncpu="$(host_cpu_count)"
                        worker_blood_jobs=$(( (ncpu + n_workers - 1) / n_workers ))
                        if [ "$worker_blood_jobs" -lt 1 ]; then
                            worker_blood_jobs=1
                        fi
                    fi

                    qfile="$WORK_TMP/shard_queue.txt"
                    qlock="$WORK_TMP/shard_queue.lock"
                    : > "$qfile"
                    for spec in "${BUILD_SPECS[@]}"; do
                        printf '%s\n' "$spec" >> "$qfile"
                    done

                    for ((w = 0; w < n_workers; w++)); do
                        wdb="$WORK_TMP/db_${w}"
                        if ! cp -cR "$base_db" "$wdb" 2>/dev/null; then
                            rm -rf "$wdb"
                            cp -R "$base_db" "$wdb"
                        fi
                    done

                    pids=()
                    wlogs=()
                    for ((w = 0; w < n_workers; w++)); do
                        wlog="$WORK_TMP/worker_${w}.log"
                        wlogs+=("$wlog")
                        wdb="$WORK_TMP/db_${w}"
                        (
                            while true; do
                                spec=""
                                pop_queue_item "$qfile" "$qlock" spec
                                [ -n "$spec" ] || break
                                pkg="${spec%%:*}"
                                rest="${spec#*:}"
                                pfx="${rest%%:*}"
                                stamp="${rest#*:}"
                                build_one_domain_shard "$wdb" "$worker_blood_jobs" "$pkg" "$pfx" "$stamp"
                            done
                        ) > "$wlog" 2>&1 &
                        pids+=("$!")
                    done

                    worker_fail=0
                    for ((w = 0; w < n_workers; w++)); do
                        if ! wait "${pids[$w]}"; then
                            worker_fail=1
                        fi
                        cat "${wlogs[$w]}" >&2
                    done
                    if [ "$worker_fail" -ne 0 ]; then
                        echo "error: one or more parallel domain-shard builds failed" >&2
                        exit 1
                    fi
                fi
            fi

            if [ "$SHARD_JOBS" -eq 1 ] || [ "${#BUILD_SPECS[@]}" -eq 1 ]; then
                for spec in "${BUILD_SPECS[@]}"; do
                    pkg="${spec%%:*}"
                    rest="${spec#*:}"
                    pfx="${rest%%:*}"
                    stamp="${rest#*:}"
                    build_one_domain_shard "" "" "$pkg" "$pfx" "$stamp"
                done
            fi
        fi

        if [ "${#STUB_SPECS[@]}" -gt 0 ]; then
            if [ "$SHARD_JOBS" -gt 1 ] && [ "${#STUB_SPECS[@]}" -gt 1 ]; then
                spids=()
                slogs=()
                n_sworkers="$SHARD_JOBS"
                if [ "$n_sworkers" -gt "${#STUB_SPECS[@]}" ]; then
                    n_sworkers="${#STUB_SPECS[@]}"
                fi
                for ((w = 0; w < n_sworkers; w++)); do
                    slog="$WORK_TMP/stub_worker_${w}.log"
                    slogs+=("$slog")
                    (
                        for ((idx = w; idx < ${#STUB_SPECS[@]}; idx += n_sworkers)); do
                            spec="${STUB_SPECS[$idx]}"
                            pfx="${spec%%:*}"
                            stamp="${spec#*:}"
                            out_a="$SHARDS_OUT_DIR/lib${pfx}.a"
                            build_stub_shard "$pfx" "$out_a" "$stamp"
                            bytes="$(wc -c < "$out_a" | tr -d '[:space:]')"
                            echo "[build_port_runner] stubbed lib${pfx}.a (${bytes} bytes)"
                        done
                    ) > "$slog" 2>&1 &
                    spids+=("$!")
                done
                sfail=0
                for ((w = 0; w < n_sworkers; w++)); do
                    if ! wait "${spids[$w]}"; then
                        sfail=1
                    fi
                    cat "${slogs[$w]}" >&2
                done
                if [ "$sfail" -ne 0 ]; then
                    echo "error: one or more stub domain-shard builds failed" >&2
                    exit 1
                fi
            else
                for spec in "${STUB_SPECS[@]}"; do
                    pfx="${spec%%:*}"
                    stamp="${spec#*:}"
                    out_a="$SHARDS_OUT_DIR/lib${pfx}.a"
                    build_stub_shard "$pfx" "$out_a" "$stamp"
                    bytes="$(wc -c < "$out_a" | tr -d '[:space:]')"
                    echo "[build_port_runner] stubbed lib${pfx}.a (${bytes} bytes)" >&2
                done
            fi
        fi
        build_cryptokit_staticlib "$SHARDS_OUT_DIR"
    fi
else
    echo "error: legacy 4-shard mode has been removed; use the default 19 domain shards (--dll-profile / --shards-spec)" >&2
    exit 2
fi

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
    if [ -n "$DB_DIR" ]; then
        BLOOD_DB="$DB_DIR" "${cmd[@]}"
    else
        "${cmd[@]}"
    fi
    exit $?
fi

cmd=("$BLOOD")
if [ "${#GLOBAL_FLAGS[@]}" -gt 0 ]; then
    cmd+=("${GLOBAL_FLAGS[@]}")
fi
cmd+=(build port_runner_cli.main "$PROFILE")
if [ -n "$OPT_LEVEL" ]; then
    cmd+=(--opt "$OPT_LEVEL")
fi
if [ -n "$LTO_MODE" ]; then
    cmd+=(--lto "$LTO_MODE")
fi
if [ "$TARGET_SET" -eq 1 ]; then
    cmd+=(--target "$TARGET")
fi
if [ -n "$OUT_PATH" ]; then
    cmd+=(-o "$OUT_PATH")
fi
if [ "${#EXTRA_ARGS[@]}" -gt 0 ]; then
    cmd+=("${EXTRA_ARGS[@]}")
fi
echo "[build_port_runner] building port_runner_cli.main (${PROFILE#--})" >&2
t0="$(now_ms)"
if [ -n "$DB_DIR" ]; then
    BLOOD_DB="$DB_DIR" "${cmd[@]}"
else
    "${cmd[@]}"
fi
t1="$(now_ms)"
if [ -n "$OUT_PATH" ] && [ -f "$OUT_PATH" ]; then
    bytes="$(wc -c < "$OUT_PATH" | tr -d '[:space:]')"
    echo "[build_port_runner] built ${OUT_PATH} (${bytes} bytes) in $(fmt_elapsed "$((t1 - t0))")" >&2
else
    echo "[build_port_runner] built port_runner_cli.main in $(fmt_elapsed "$((t1 - t0))")" >&2
fi
