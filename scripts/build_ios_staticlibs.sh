#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
# Build iOS ARM64 static libraries (`lib<pfx>.a`) for Blood Win32 shards, compile
# minimal C stubs for omitted shards, and (with `--core`) stage an APFS-CoW
# shadow copy of `blood/` with `libs`/`frameworks`/`lib_dirs`/`ld_flags` stripped
# so `blood 0.0.26 --emit staticlib --target ios-arm64` can emit `lib<pkg>_ios.a`
# plus `ios_link_flags.txt` until Blood adds `Ffi.ios`.
#
# Written to run cleanly under bash 3.2+ and zsh (`set -euo pipefail`, no `path`
# variable, no bash-4+ features, no 0-indexed array subscripting).
set -euo pipefail

BLOOD="${BLOOD:-blood}"
REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
BLOOD_DIR="$REPO_ROOT/blood"

SHARDS_CSV=""
SHARDS_CSV_SET=0
SHARDS_SPEC=""
FOR_GAME=""
FOR_GAME_MANIFEST=""
SHARD_SET=""
OUT_DIR="$REPO_ROOT/out/ios-staticlibs"
OPT_LEVEL=""
LTO_MODE=""
PROFILE="--release"
TARGET_TRIPLE="ios-arm64"
MINOS="17.4"
SDK_NAME=""
BUILD_CORE=0
CORE_PKG="port-runner"
CORE_PREFIX=""
STRIP_ONLY=0
NO_STUBS=0
REBUILD_SHARDS=0
SHARD_JOBS=4
DB_DIR=""

SHADOW_TMP=""
STUB_TMP=""
PLAN_TMP=""
CK_TMP=""
SHARD_TMP=""

cleanup() {
    if [ -n "$SHADOW_TMP" ] && [ -d "$SHADOW_TMP" ]; then
        rm -rf "$SHADOW_TMP" || true
    fi
    if [ -n "$STUB_TMP" ] && [ -d "$STUB_TMP" ]; then
        rm -rf "$STUB_TMP" || true
    fi
    if [ -n "$PLAN_TMP" ] && [ -d "$PLAN_TMP" ]; then
        rm -rf "$PLAN_TMP" || true
    fi
    if [ -n "$CK_TMP" ] && [ -d "$CK_TMP" ]; then
        rm -rf "$CK_TMP" || true
    fi
    if [ -n "$SHARD_TMP" ] && [ -d "$SHARD_TMP" ]; then
        rm -rf "$SHARD_TMP" || true
    fi
}
trap cleanup EXIT INT TERM

usage() {
    cat <<'EOF'
Usage: scripts/build_ios_staticlibs.sh [OPTIONS]

Build requested Win32 domain shards as iOS ARM64 static archives directly with
`blood build ... --emit staticlib --rt-prefix <pfx> --target ios-arm64`, emit a
22-line C stub `.a` for omitted shards, and optionally run an APFS-CoW shadow-
manifest strip build for a core package (`--core`).

Options:
  --shards <csv>          Comma-separated shard prefixes or package names
                          (e.g. wsysadmin,wnetras), `all`, or `none`.
                          Defaults to `all` without `--core`, or skips shards
                          when `--core` is passed without `--shards`.
  --shards-spec <json>    JSON spec (`required_shards.json`) with `shards` and
                          optional `stub_shards` arrays.
  --for-game <dir>        Scan a game install via `tools/plan_game_shards.py`
                          to select required domain shards.
  --for-game-manifest <t> Optional `game.toml` manifest passed to
                          `tools/plan_game_shards.py` (also `--manifest`).
  --shard-set <set>       Catalog to use: `domain19` (default; legacy `wave4`
                          was removed after the Stage-3 19-shard migration).
  --out-dir <dir>         Output directory (default: out/ios-staticlibs).
  --opt <s|z|2|3>         Optimization level passed to `blood build --opt`
                          (also accepts `0` or `1`).
  --lto <off|thin|full>   LTO mode passed to `blood build --lto`.
  --release | --dev       Build profile for `blood build` (default: --release).
  --target <triple>       Blood target triple (default: ios-arm64).
  --minos <ver>           iOS min version for C stubs (default: 17.4).
  --sdk <name>            Xcode SDK for C stubs (default: iphoneos, or
                          iphonesimulator when --target contains `sim`).
  --no-stubs              Do not emit stub `.a` archives for omitted shards.
  --shard-jobs <N>        Parallel workers for iOS shard/stub builds using
                          isolated CoW `--db` clones (default: 4).
  --rebuild-shards        Force rebuilding shards, stubs, and CryptoKit
                          (ignore `.stamp` cache files).
  --core                  Stage an APFS-CoW shadow copy of `--core-pkg`'s
                          transitive package closure under `blood/` (excluding
                          `.blood` and `prebuilt`), strip `libs`/`frameworks`/
                          `lib_dirs`/`ld_flags` from `package.blood`, build
                          `--core-pkg` to `lib<name>_ios.a`, and emit
                          `ios_link_flags.txt`.
  --core-pkg <pkg>        Package directory under `blood/packages/` for `--core`
                          (default: port-runner). Implies `--core`.
  --core-prefix <pfx>     Override `--rt-prefix` for `--core-pkg`.
  --strip-only            With `--core`, stage/strip the shadow workspace and
                          emit `ios_link_flags.txt` without invoking `blood build`.
  --db <dir>              Blood store directory for non-shadow shard builds.
  -h, --help              Show this help message.

Note: `ios_link_flags.txt` contains one linker flag per line (no `#` comments)
so it can be passed as `@ios_link_flags.txt` or `$(cat ios_link_flags.txt)`.
For iOS Simulator or devices without MetalFX, replace `-framework MetalFX` with
`-weak_framework MetalFX` (or omit it on Simulator).
EOF
}

abs_from_cwd() {
    case "$1" in
        /*) printf '%s\n' "$1" ;;
        *)  printf '%s/%s\n' "$PWD" "$1" ;;
    esac
}

validate_opt() {
    case "$1" in
        0|1|2|3|s|z) ;;
        *) echo "error: invalid --opt '$1' (expected s, z, 2, 3, 0, or 1)" >&2; exit 2 ;;
    esac
}

validate_lto() {
    case "$1" in
        off|thin|full) ;;
        *) echo "error: invalid --lto '$1' (expected off, thin, or full)" >&2; exit 2 ;;
    esac
}

validate_prefix() {
    case "$1" in
        ""|*_ ) echo "error: invalid --rt-prefix '$1'" >&2; exit 2 ;;
    esac
    python3 - "$1" <<'PY'
import re, sys
if not re.fullmatch(r"[A-Za-z][A-Za-z0-9_]{0,31}", sys.argv[1]) or sys.argv[1].endswith("_"):
    sys.stderr.write(f"error: invalid --rt-prefix '{sys.argv[1]}'\n")
    sys.exit(2)
PY
}

while [ $# -gt 0 ]; do
    case "$1" in
        --shards)
            [ $# -ge 2 ] || { echo "error: --shards requires a value" >&2; exit 2; }
            SHARDS_CSV="$2"
            SHARDS_CSV_SET=1
            shift 2
            ;;
        --shards=*)
            SHARDS_CSV="${1#--shards=}"
            SHARDS_CSV_SET=1
            shift
            ;;
        --shards-spec)
            [ $# -ge 2 ] || { echo "error: --shards-spec requires a value" >&2; exit 2; }
            SHARDS_SPEC="$(abs_from_cwd "$2")"
            shift 2
            ;;
        --shards-spec=*)
            SHARDS_SPEC="$(abs_from_cwd "${1#--shards-spec=}")"
            shift
            ;;
        --for-game)
            [ $# -ge 2 ] || { echo "error: --for-game requires a value" >&2; exit 2; }
            FOR_GAME="$(abs_from_cwd "$2")"
            shift 2
            ;;
        --for-game=*)
            FOR_GAME="$(abs_from_cwd "${1#--for-game=}")"
            shift
            ;;
        --for-game-manifest|--manifest)
            [ $# -ge 2 ] || { echo "error: $1 requires a value" >&2; exit 2; }
            FOR_GAME_MANIFEST="$(abs_from_cwd "$2")"
            shift 2
            ;;
        --for-game-manifest=*|--manifest=*)
            FOR_GAME_MANIFEST="$(abs_from_cwd "${1#*=}")"
            shift
            ;;
        --shard-set)
            [ $# -ge 2 ] || { echo "error: --shard-set requires a value" >&2; exit 2; }
            SHARD_SET="$2"
            shift 2
            ;;
        --shard-set=*)
            SHARD_SET="${1#--shard-set=}"
            shift
            ;;
        --out-dir)
            [ $# -ge 2 ] || { echo "error: --out-dir requires a value" >&2; exit 2; }
            OUT_DIR="$(abs_from_cwd "$2")"
            shift 2
            ;;
        --out-dir=*)
            OUT_DIR="$(abs_from_cwd "${1#--out-dir=}")"
            shift
            ;;
        --opt)
            [ $# -ge 2 ] || { echo "error: --opt requires a value" >&2; exit 2; }
            OPT_LEVEL="$2"
            validate_opt "$OPT_LEVEL"
            shift 2
            ;;
        --opt=*)
            OPT_LEVEL="${1#--opt=}"
            validate_opt "$OPT_LEVEL"
            shift
            ;;
        --lto)
            [ $# -ge 2 ] || { echo "error: --lto requires a value" >&2; exit 2; }
            LTO_MODE="$2"
            validate_lto "$LTO_MODE"
            shift 2
            ;;
        --lto=*)
            LTO_MODE="${1#--lto=}"
            validate_lto "$LTO_MODE"
            shift
            ;;
        --release)
            PROFILE="--release"
            shift
            ;;
        --dev)
            PROFILE="--dev"
            shift
            ;;
        --target)
            [ $# -ge 2 ] || { echo "error: --target requires a value" >&2; exit 2; }
            TARGET_TRIPLE="$2"
            shift 2
            ;;
        --target=*)
            TARGET_TRIPLE="${1#--target=}"
            shift
            ;;
        --minos)
            [ $# -ge 2 ] || { echo "error: --minos requires a value" >&2; exit 2; }
            MINOS="$2"
            shift 2
            ;;
        --minos=*)
            MINOS="${1#--minos=}"
            shift
            ;;
        --sdk)
            [ $# -ge 2 ] || { echo "error: --sdk requires a value" >&2; exit 2; }
            SDK_NAME="$2"
            shift 2
            ;;
        --sdk=*)
            SDK_NAME="${1#--sdk=}"
            shift
            ;;
        --no-stubs)
            NO_STUBS=1
            shift
            ;;
        --rebuild-shards)
            REBUILD_SHARDS=1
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
        --core)
            BUILD_CORE=1
            shift
            ;;
        --core-pkg)
            [ $# -ge 2 ] || { echo "error: --core-pkg requires a value" >&2; exit 2; }
            BUILD_CORE=1
            CORE_PKG="$2"
            shift 2
            ;;
        --core-pkg=*)
            BUILD_CORE=1
            CORE_PKG="${1#--core-pkg=}"
            shift
            ;;
        --core-prefix)
            [ $# -ge 2 ] || { echo "error: --core-prefix requires a value" >&2; exit 2; }
            CORE_PREFIX="$2"
            shift 2
            ;;
        --core-prefix=*)
            CORE_PREFIX="${1#--core-prefix=}"
            shift
            ;;
        --strip-only)
            BUILD_CORE=1
            STRIP_ONLY=1
            shift
            ;;
        --db)
            [ $# -ge 2 ] || { echo "error: --db requires a value" >&2; exit 2; }
            DB_DIR="$(abs_from_cwd "$2")"
            shift 2
            ;;
        --db=*)
            DB_DIR="$(abs_from_cwd "${1#--db=}")"
            shift
            ;;
        -h|--help)
            usage
            exit 0
            ;;
        *)
            echo "error: unknown option '$1'" >&2
            usage >&2
            exit 2
            ;;
    esac
done

if [ -n "$FOR_GAME" ] && { [ "$SHARDS_CSV_SET" -eq 1 ] || [ -n "$SHARDS_SPEC" ]; }; then
    echo "error: --for-game cannot be combined with --shards or --shards-spec" >&2
    exit 2
fi

if [ -n "$FOR_GAME_MANIFEST" ] && [ -z "$FOR_GAME" ]; then
    echo "error: --for-game-manifest / --manifest requires --for-game" >&2
    exit 2
fi

if [ "$SHARDS_CSV_SET" -eq 1 ] && [ -n "$SHARDS_SPEC" ]; then
    echo "error: pass either --shards or --shards-spec, not both" >&2
    exit 2
fi

if [ -n "$SHARD_SET" ] && [ "$SHARD_SET" != "domain19" ]; then
    echo "error: invalid --shard-set '$SHARD_SET' (expected domain19; legacy wave4 shards were removed)" >&2
    exit 2
fi

if ! printf '%s' "$SHARD_JOBS" | grep -qE '^[1-9][0-9]*$'; then
    echo "error: --shard-jobs must be a positive integer (got '$SHARD_JOBS')" >&2
    exit 2
fi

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

maybe_raise_blood_cache_cap

if [ -z "$SDK_NAME" ]; then
    case "$TARGET_TRIPLE" in
        *sim*) SDK_NAME="iphonesimulator" ;;
        *)     SDK_NAME="iphoneos" ;;
    esac
fi

if [ ! -d "$BLOOD_DIR/packages" ]; then
    echo "error: expected Blood workspace at $BLOOD_DIR" >&2
    exit 1
fi

mkdir -p "$OUT_DIR"

if [ -n "$FOR_GAME" ]; then
    if [ ! -d "$FOR_GAME" ]; then
        echo "error: --for-game directory not found: $FOR_GAME" >&2
        exit 1
    fi
    if [ -n "$FOR_GAME_MANIFEST" ] && [ ! -f "$FOR_GAME_MANIFEST" ]; then
        echo "error: --for-game-manifest file not found: $FOR_GAME_MANIFEST" >&2
        exit 1
    fi
    tmp_plan_root="${TMPDIR:-/tmp}"
    tmp_plan_root="${tmp_plan_root%/}"
    PLAN_TMP="$(mktemp -d "${tmp_plan_root}/aspf-ios-plan.XXXXXX")"
    SHARDS_SPEC="$PLAN_TMP/required_shards.json"
    plan_cmd=(python3 "$REPO_ROOT/tools/plan_game_shards.py" --game-dir "$FOR_GAME" --out "$SHARDS_SPEC")
    if [ -n "$FOR_GAME_MANIFEST" ]; then
        plan_cmd+=(--manifest "$FOR_GAME_MANIFEST")
    fi
    "${plan_cmd[@]}"
fi

RUN_SHARDS=1
if [ "$SHARDS_CSV_SET" -eq 0 ] && [ -z "$SHARDS_SPEC" ]; then
    if [ "$BUILD_CORE" -eq 1 ]; then
        RUN_SHARDS=0
    else
        SHARDS_CSV="all"
    fi
fi

# Resolve which shards to compile vs stub using Python so JSON parsing, CSV
# normalization, deduplication, and bash/zsh parity stay exact.
BUILD_SPECS=()
STUB_PFXS=()

if [ "$RUN_SHARDS" -eq 1 ]; then
    resolved_plan="$(python3 - "$SHARDS_CSV" "$SHARDS_SPEC" "$SHARD_SET" "$NO_STUBS" <<'PY'
import json, re, sys

csv_arg, spec_file, shard_set, no_stubs_str = sys.argv[1:5]
no_stubs = no_stubs_str == "1"

domain19 = [
    ("win32-shard-kernel", "wkernel"),
    ("win32-shard-ntdll", "wntdll"),
    ("win32-shard-user32", "wuser32"),
    ("win32-shard-win32u", "wwin32u"),
    ("win32-shard-gdi-d2d", "wgdid2d"),
    ("win32-shard-shell", "wshell"),
    ("win32-shard-ole", "wole"),
    ("win32-shard-combase", "wcombase"),
    ("win32-shard-winstor", "wwinstor"),
    ("win32-shard-mf", "wmf"),
    ("win32-shard-codecs", "wcodecs"),
    ("win32-shard-audio", "waudio"),
    ("win32-shard-gfx", "wgfx"),
    ("win32-shard-net", "wnet"),
    ("win32-shard-netras", "wnetras"),
    ("win32-shard-dotnet", "wdotnet"),
    ("win32-shard-data", "wdata"),
    ("win32-shard-diag", "wdiag"),
    ("win32-shard-sysadmin", "wsysadmin"),
]

catalog = domain19

explicit_stubs = None
if spec_file:
    with open(spec_file, "r", encoding="utf-8") as fh:
        doc = json.load(fh)
    if isinstance(doc, list):
        raw_req = [str(x).strip() for x in doc if str(x).strip()]
    elif isinstance(doc, dict) and isinstance(doc.get("shards"), list):
        raw_req = [str(x).strip() for x in doc["shards"] if str(x).strip()]
        if "stub_shards" in doc and doc["stub_shards"] is not None:
            if not isinstance(doc["stub_shards"], list):
                sys.stderr.write(f"error: {spec_file} 'stub_shards' must be an array\n")
                sys.exit(2)
            explicit_stubs = [str(x).strip() for x in doc["stub_shards"] if str(x).strip()]
    else:
        sys.stderr.write(f"error: {spec_file} must be a JSON array or object with a 'shards' array\n")
        sys.exit(2)
else:
    if csv_arg in ("", "none"):
        raw_req = []
    elif csv_arg == "all":
        raw_req = [pfx for _, pfx in catalog]
    else:
        raw_req = [t.strip() for t in csv_arg.split(",") if t.strip()]

by_key = {}
for pkg, pfx in catalog:
    by_key[pkg] = (pkg, pfx)
    by_key[pfx] = (pkg, pfx)

build_list = []
build_seen = set()
for tok in raw_req:
    if tok not in by_key:
        valid = ", ".join(pfx for _, pfx in catalog)
        sys.stderr.write(f"error: unknown shard '{tok}' (valid: {valid})\n")
        sys.exit(2)
    pkg, pfx = by_key[tok]
    if pfx not in build_seen:
        build_seen.add(pfx)
        build_list.append((pkg, pfx))

stub_list = []
if not no_stubs:
    if explicit_stubs is not None:
        stub_seen = set()
        for tok in explicit_stubs:
            if tok in by_key:
                pfx = by_key[tok][1]
            elif re.fullmatch(r"[A-Za-z][A-Za-z0-9_]{0,31}", tok) and not tok.endswith("_"):
                pfx = tok
            else:
                sys.stderr.write(f"error: invalid stub shard prefix '{tok}'\n")
                sys.exit(2)
            if pfx not in build_seen and pfx not in stub_seen:
                stub_seen.add(pfx)
                stub_list.append(pfx)
    else:
        for _, pfx in catalog:
            if pfx not in build_seen:
                stub_list.append(pfx)

for pkg, pfx in build_list:
    print(f"BUILD {pkg}:{pfx}")
for pfx in stub_list:
    print(f"STUB {pfx}")
PY
)"
    while IFS= read -r plan_line; do
        case "$plan_line" in
            BUILD\ *) BUILD_SPECS+=("${plan_line#BUILD }") ;;
            STUB\ *)  STUB_PFXS+=("${plan_line#STUB }") ;;
        esac
    done <<EOF
$resolved_plan
EOF
fi

compile_shard_stubs() {
    if [ "${#STUB_PFXS[@]}" -eq 0 ]; then
        return 0
    fi
    local tmp_root="${TMPDIR:-/tmp}"
    tmp_root="${tmp_root%/}"
    STUB_TMP="$(mktemp -d "${tmp_root}/aspf-ios-stubs.XXXXXX")"
    local stub_c="$STUB_TMP/shard_stub.c"
    cat > "$stub_c" <<'EOF'
// SPDX-License-Identifier: MIT OR Apache-2.0
#include <stdint.h>
#define CAT2(a, b) a##_##b
#define FN(p, n) CAT2(p, n)
int32_t     FN(PFX, thread_enter)(void) { return 0; }
void        FN(PFX, thread_leave)(void) {}
int32_t     FN(PFX, last_trap_code)(void) { return 0; }
const char *FN(PFX, last_trap_msg)(void) { return ""; }
int32_t     FN(PFX, cdylib_last_trap)(void) { return 0; }
void        FN(PFX, probe_bounds)(uint64_t *b, uint64_t *e) { if (b) *b = 0; if (e) *e = 0; }
void        FN(PFX, set_host)(uint64_t fn, uint64_t sf, uint64_t st) { (void)fn; (void)sf; (void)st; }
uint64_t    FN(PFX, create)(void) { return 1; }
uint32_t    FN(PFX, export_count)(uint64_t h) { (void)h; return 0; }
int32_t     FN(PFX, get_export)(uint64_t h, uint32_t i, uint64_t r, uint64_t s, uint32_t c) { (void)h; (void)i; (void)r; (void)s; (void)c; return -1; }
uint32_t    FN(PFX, contains_va)(uint64_t h, uint64_t va) { (void)h; (void)va; return 0; }
int32_t     FN(PFX, dispatch)(uint64_t h, uint64_t req, uint64_t rep) { (void)h; (void)req; (void)rep; return -1; }
void        FN(PFX, destroy)(uint64_t h) { (void)h; }
EOF
    local min_flag="-mios-version-min=${MINOS}"
    if [ "$SDK_NAME" = "iphonesimulator" ]; then
        min_flag="-mios-simulator-version-min=${MINOS}"
    fi
    local clang_ver
    clang_ver="$(xcrun --sdk "$SDK_NAME" clang --version 2>/dev/null | head -n 1 || true)"
    local pfx_list_file="$STUB_TMP/stub_pfxs.txt"
    : > "$pfx_list_file"
    local pfx
    for pfx in "${STUB_PFXS[@]}"; do
        printf '%s\n' "$pfx" >> "$pfx_list_file"
    done
    local stub_plan_file="$STUB_TMP/stub_plan.txt"
    local stub_cached=0
    local stub_dirty=0
    python3 -B - "$OUT_DIR" "$stub_c" "$SDK_NAME" "$MINOS" "$clang_ver" "$REBUILD_SHARDS" "$pfx_list_file" "$stub_plan_file" <<'PY'
import hashlib, os, sys
out_dir, stub_c, sdk, minos, clang_ver, rebuild_s, pfx_file, plan_file = sys.argv[1:9]
rebuild = rebuild_s == "1"
stub_bytes = open(stub_c, "rb").read()
dirty = []
cached = 0
for pfx in open(pfx_file, encoding="utf-8").read().splitlines():
    if not pfx:
        continue
    h = hashlib.sha256()
    h.update(b"ios-stub-v1\0")
    for s in (sdk, minos, clang_ver, pfx):
        h.update(s.encode("utf-8", "replace") + b"\0")
    h.update(stub_bytes)
    stamp = h.hexdigest()
    out_a = os.path.join(out_dir, f"lib{pfx}.a")
    sf = os.path.join(out_dir, f".lib{pfx}.a.stamp")
    cur = ""
    try:
        cur = open(sf, encoding="utf-8").read().strip()
    except OSError:
        pass
    if not rebuild and os.path.isfile(out_a) and os.path.getsize(out_a) > 0 and cur == stamp:
        cached += 1
    else:
        dirty.append(f"{pfx}:{stamp}")
with open(plan_file, "w", encoding="utf-8") as fh:
    for row in dirty:
        fh.write(row + "\n")
PY
    stub_dirty="$(wc -l < "$stub_plan_file" | tr -d '[:space:]')"
    stub_cached=$(( ${#STUB_PFXS[@]} - stub_dirty ))
    echo "[build_ios_staticlibs] stubs (${SDK_NAME} minos ${MINOS}): build=${stub_dirty}, cached=${stub_cached}, jobs=${SHARD_JOBS}" >&2
    if [ "$stub_dirty" -eq 0 ]; then
        return 0
    fi
    build_one_ios_stub() {
        local item="$1"
        local spfx="${item%%:*}"
        local sstamp="${item#*:}"
        local stub_o="$STUB_TMP/stub_${spfx}.o"
        local tmp_a="$STUB_TMP/lib${spfx}.a.tmp"
        local out_a="$OUT_DIR/lib${spfx}.a"
        xcrun --sdk "$SDK_NAME" clang -arch arm64 "$min_flag" \
            -O2 -std=c11 -Wall -Wextra -Werror \
            -DPFX="$spfx" -c "$stub_c" -o "$stub_o"
        rm -f "$tmp_a"
        xcrun ar rcs "$tmp_a" "$stub_o"
        rm -f "$stub_o"
        mv -f "$tmp_a" "$out_a"
        write_stamp "$out_a" "$sstamp"
        local bytes
        bytes="$(wc -c < "$out_a" | tr -d '[:space:]')"
        echo "[build_ios_staticlibs] stub  lib${spfx}.a (${bytes} bytes, ${SDK_NAME} minos ${MINOS})" >&2
    }
    if [ "$SHARD_JOBS" -gt 1 ] && [ "$stub_dirty" -gt 1 ]; then
        local qlock="$STUB_TMP/stub.lock"
        local n_workers="$SHARD_JOBS"
        if [ "$n_workers" -gt "$stub_dirty" ]; then
            n_workers="$stub_dirty"
        fi
        local pids=()
        local w=0
        while [ "$w" -lt "$n_workers" ]; do
            (
                while true; do
                    item=""
                    pop_queue_item "$stub_plan_file" "$qlock" item
                    [ -n "$item" ] || break
                    build_one_ios_stub "$item"
                done
            ) &
            pids+=("$!")
            w=$((w + 1))
        done
        local sfail=0 pid
        for pid in "${pids[@]}"; do
            if ! wait "$pid"; then
                sfail=1
            fi
        done
        if [ "$sfail" -ne 0 ]; then
            echo "error: one or more iOS stub shard builds failed" >&2
            exit 1
        fi
    else
        local item
        while IFS= read -r item; do
            [ -n "$item" ] || continue
            build_one_ios_stub "$item"
        done < "$stub_plan_file"
    fi
}

build_real_shards() {
    if [ "${#BUILD_SPECS[@]}" -eq 0 ]; then
        return 0
    fi
    local spec pkg pfx
    for spec in "${BUILD_SPECS[@]}"; do
        pkg="${spec%%:*}"
        if [ ! -f "$BLOOD_DIR/packages/${pkg}/package.blood" ]; then
            echo "error: shard package blood/packages/${pkg} not found" >&2
            exit 1
        fi
    done

    local tmp_root="${TMPDIR:-/tmp}"
    tmp_root="${tmp_root%/}"
    SHARD_TMP="$(mktemp -d "${tmp_root}/aspf-ios-shards.XXXXXX")"
    local spec_file="$SHARD_TMP/specs.txt"
    local queue_file="$SHARD_TMP/queue.txt"
    : > "$spec_file"
    for spec in "${BUILD_SPECS[@]}"; do
        printf '%s\n' "$spec" >> "$spec_file"
    done
    local blood_ver
    blood_ver="$("$BLOOD" --version 2>/dev/null | head -n 1 || true)"
    python3 -B - "$BLOOD_DIR" "$OUT_DIR" "$blood_ver" "$TARGET_TRIPLE" "$PROFILE" "$OPT_LEVEL" "$LTO_MODE" "$REBUILD_SHARDS" "$spec_file" "$queue_file" <<'PY'
import glob, hashlib, os, re, sys

blood_dir, out_dir, blood_ver, target, profile, opt, lto, rebuild_s, spec_file, q_file = sys.argv[1:11]
rebuild = rebuild_s == "1"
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
def hash_pkg(pdir):
    if pdir in pkg_hash_cache:
        return pkg_hash_cache[pdir]
    h = hashlib.sha256()
    total = 0
    rdir = os.path.join(blood_dir, "packages", pdir)
    for cur, dirs, files in os.walk(rdir):
        dirs[:] = sorted(d for d in dirs if d not in (".blood", "prebuilt"))
        for fn in sorted(files):
            fp = os.path.join(cur, fn)
            if not os.path.isfile(fp):
                continue
            rel = os.path.relpath(fp, rdir).replace("\\", "/")
            h.update(rel.encode("utf-8", "replace") + b"\0")
            try:
                with open(fp, "rb") as fh:
                    while True:
                        chunk = fh.read(1 << 20)
                        if not chunk:
                            break
                        h.update(chunk)
                        total += len(chunk)
            except OSError:
                h.update(b"<unreadable>")
            h.update(b"\0")
    res = (h.hexdigest(), total)
    pkg_hash_cache[pdir] = res
    return res

dirty = []
for line in open(spec_file, encoding="utf-8").read().splitlines():
    if not line:
        continue
    pkg_dir, pfx = line.split(":", 1)
    rname = dir_to_name.get(pkg_dir, pkg_dir.replace("-", "_"))
    seen = set()
    stack = [rname] if rname in pkgs else []
    while stack:
        cur = stack.pop()
        if cur in seen or cur not in pkgs:
            continue
        seen.add(cur)
        stack.extend(pkgs[cur][1])
    cdirs = sorted({pkgs[n][0] for n in seen} | {pkg_dir})
    h = hashlib.sha256()
    h.update(b"ios-shard-v1\0")
    for s in (blood_ver, target, profile, opt, lto, pkg_dir, pfx):
        h.update(s.encode("utf-8", "replace") + b"\0")
    h.update(ws_bytes + b"\0")
    sz_sum = 0
    for cd in cdirs:
        if not os.path.isdir(os.path.join(blood_dir, "packages", cd)):
            continue
        dig, sz = hash_pkg(cd)
        h.update(f"{cd}:{dig}\0".encode("utf-8"))
        sz_sum += sz
    stamp = h.hexdigest()
    out_a = os.path.join(out_dir, f"lib{pfx}.a")
    sf = os.path.join(out_dir, f".lib{pfx}.a.stamp")
    cur_stamp = ""
    try:
        cur_stamp = open(sf, encoding="utf-8").read().strip()
    except OSError:
        pass
    if not rebuild and os.path.isfile(out_a) and os.path.getsize(out_a) > 0 and cur_stamp == stamp:
        continue
    dirty.append((sz_sum, pkg_dir, pfx, stamp))

dirty.sort(key=lambda item: (-item[0], item[1]))
with open(q_file, "w", encoding="utf-8") as fh:
    for _, pkg_dir, pfx, stamp in dirty:
        fh.write(f"{pkg_dir}:{pfx}:{stamp}\n")
PY

    local dirty_count cached_count
    dirty_count="$(wc -l < "$queue_file" | tr -d '[:space:]')"
    cached_count=$(( ${#BUILD_SPECS[@]} - dirty_count ))
    echo "[build_ios_staticlibs] shards (${TARGET_TRIPLE}, ${PROFILE#--}${OPT_LEVEL:+, opt=$OPT_LEVEL}${LTO_MODE:+, lto=$LTO_MODE}): build=${dirty_count}, cached=${cached_count}, jobs=${SHARD_JOBS} -> ${OUT_DIR}" >&2
    if [ "$dirty_count" -eq 0 ]; then
        return 0
    fi

    build_one_ios_shard() {
        local db_override="$1"
        local jobs_override="$2"
        local item="$3"
        local spkg="${item%%:*}"
        local srest="${item#*:}"
        local spfx="${srest%%:*}"
        local sstamp="${srest#*:}"
        local out_a="$OUT_DIR/lib${spfx}.a"
        local tmp_a="$SHARD_TMP/lib${spfx}.a.tmp"
        local eff_db="$DB_DIR"
        if [ -n "$db_override" ]; then
            eff_db="$db_override"
        fi
        local cmd=("$BLOOD")
        if [ -n "$eff_db" ]; then
            cmd+=(--db "$eff_db")
        fi
        cmd+=(build "packages/${spkg}" --emit staticlib --rt-prefix "$spfx" --target "$TARGET_TRIPLE" "$PROFILE")
        if [ -n "$OPT_LEVEL" ]; then
            cmd+=(--opt "$OPT_LEVEL")
        fi
        # Forward `--lto` (e.g. `--lto off` to stay safe against `crc32` `PMULL`
        # lowering on `ios-arm64`, or `thin`/`full` when explicitly requested).
        if [ -n "$LTO_MODE" ]; then
            cmd+=(--lto "$LTO_MODE")
        fi
        cmd+=(-o "$tmp_a")
        rm -f "$tmp_a"
        echo "[build_ios_staticlibs] build ${spkg} (${spfx}, ${TARGET_TRIPLE}, ${PROFILE#--}${OPT_LEVEL:+, opt=$OPT_LEVEL}${LTO_MODE:+, lto=$LTO_MODE}) -> lib${spfx}.a" >&2
        if [ -n "$eff_db" ] && [ -n "$jobs_override" ]; then
            BLOOD_DB="$eff_db" BLOOD_JOBS="$jobs_override" "${cmd[@]}"
        elif [ -n "$eff_db" ]; then
            BLOOD_DB="$eff_db" "${cmd[@]}"
        elif [ -n "$jobs_override" ]; then
            BLOOD_JOBS="$jobs_override" "${cmd[@]}"
        else
            "${cmd[@]}"
        fi
        mv -f "$tmp_a" "$out_a"
        write_stamp "$out_a" "$sstamp"
        local bytes
        bytes="$(wc -c < "$out_a" | tr -d '[:space:]')"
        echo "[build_ios_staticlibs] built lib${spfx}.a (${bytes} bytes)" >&2
    }

    (
        cd "$BLOOD_DIR"
        if [ "$SHARD_JOBS" -gt 1 ] && [ "$dirty_count" -gt 1 ]; then
            local base_db="$DB_DIR"
            if [ -z "$base_db" ]; then
                base_db="$SHARD_TMP/base-db"
            fi
            local warm_pkgs=() item
            while IFS= read -r item; do
                [ -n "$item" ] || continue
                warm_pkgs+=("packages/${item%%:*}")
            done < "$queue_file"
            echo "[build_ios_staticlibs] warming Blood store before ${SHARD_JOBS}-way parallel iOS shard builds (${dirty_count} shard(s))" >&2
            BLOOD_DB="$base_db" "$BLOOD" --db "$base_db" check "${warm_pkgs[@]}"

            local n_workers="$SHARD_JOBS"
            if [ "$n_workers" -gt "$dirty_count" ]; then
                n_workers="$dirty_count"
            fi
            local worker_blood_jobs=""
            if [ -z "${BLOOD_JOBS:-}" ]; then
                local ncpu
                ncpu="$(host_cpu_count)"
                worker_blood_jobs=$(( (ncpu + n_workers - 1) / n_workers ))
                if [ "$worker_blood_jobs" -lt 1 ]; then
                    worker_blood_jobs=1
                fi
            fi

            local qlock="$SHARD_TMP/queue.lock"
            local pids=() wlogs=()
            local w=0
            while [ "$w" -lt "$n_workers" ]; do
                local wdb="$SHARD_TMP/db_${w}"
                clone_tree_entry "$base_db" "$wdb"
                local wlog="$SHARD_TMP/worker_${w}.log"
                wlogs+=("$wlog")
                (
                    while true; do
                        qitem=""
                        pop_queue_item "$queue_file" "$qlock" qitem
                        [ -n "$qitem" ] || break
                        build_one_ios_shard "$wdb" "$worker_blood_jobs" "$qitem"
                    done
                ) > "$wlog" 2>&1 &
                pids+=("$!")
                w=$((w + 1))
            done
            local fail_flag=0 pid
            for pid in "${pids[@]}"; do
                if ! wait "$pid"; then
                    fail_flag=1
                fi
            done
            for wlog in "${wlogs[@]}"; do
                cat "$wlog" >&2
            done
            if [ "$fail_flag" -ne 0 ]; then
                echo "error: one or more parallel iOS shard builds failed" >&2
                exit 1
            fi
        else
            local item
            while IFS= read -r item; do
                [ -n "$item" ] || continue
                build_one_ios_shard "" "" "$item"
            done < "$queue_file"
        fi
    )
}

clone_tree_entry() {
    local src_item="$1"
    local dst_item="$2"
    if ! cp -cR "$src_item" "$dst_item" 2>/dev/null; then
        rm -rf "$dst_item"
        cp -R "$src_item" "$dst_item"
    fi
}

find_llvm_objcopy() {
    if [ -n "${LLVM_OBJCOPY:-}" ]; then
        if [ -x "${LLVM_OBJCOPY}" ]; then
            printf '%s\n' "${LLVM_OBJCOPY}"
            return 0
        fi
        local env_found=""
        if env_found="$(command -v "${LLVM_OBJCOPY}" 2>/dev/null)" && [ -n "$env_found" ]; then
            printf '%s\n' "$env_found"
            return 0
        fi
    fi
    local found=""
    if found="$(command -v llvm-objcopy 2>/dev/null)" && [ -n "$found" ]; then
        printf '%s\n' "$found"
        return 0
    fi
    if [ -n "${HOME:-}" ] && [ -x "${HOME}/.swiftly/bin/llvm-objcopy" ]; then
        printf '%s\n' "${HOME}/.swiftly/bin/llvm-objcopy"
        return 0
    fi
    if [ -x "/opt/homebrew/opt/llvm/bin/llvm-objcopy" ]; then
        printf '%s\n' "/opt/homebrew/opt/llvm/bin/llvm-objcopy"
        return 0
    fi
    return 1
}

globalize_static_aot_symbols() {
    local archive="$1"
    local nm_out=""
    if ! nm_out="$(xcrun nm "$archive" 2>/dev/null)"; then
        echo "[build_ios_staticlibs] warning: xcrun nm failed on $(basename "$archive"); skipping static AOT symbol globalize" >&2
        return 0
    fi
    local local_syms=""
    local_syms="$(printf '%s\n' "$nm_out" | awk 'NF >= 2 && $(NF-1) == "t" && ($NF == "_port_static_aot_register_desc" || $NF == "_port_static_aot_host_xfer" || $NF ~ /^_aspf_(z|bc)_/) { print $NF }' | sort -u)"
    if [ -z "$local_syms" ]; then
        return 0
    fi
    local objcopy_bin=""
    if ! objcopy_bin="$(find_llvm_objcopy)"; then
        echo "[build_ios_staticlibs] warning: llvm-objcopy not found; leaving localized static AOT symbols in $(basename "$archive") as local 't' (set LLVM_OBJCOPY or install llvm/swiftly)" >&2
        return 0
    fi
    echo "[build_ios_staticlibs] globalizing static AOT and shared C-ABI symbols in $(basename "$archive") via ${objcopy_bin}" >&2
    local sym_file=""
    sym_file="$(mktemp "${TMPDIR:-/tmp}/aspf-globalize.XXXXXX")"
    printf '%s\n' "$local_syms" > "$sym_file"
    "$objcopy_bin" --globalize-symbols="$sym_file" "$archive"
    rm -f "$sym_file"
    xcrun ranlib "$archive"
}

build_core_shadow() {
    if [ ! -f "$BLOOD_DIR/packages/${CORE_PKG}/package.blood" ]; then
        echo "error: core package blood/packages/${CORE_PKG} not found" >&2
        exit 1
    fi

    local core_ident
    core_ident="$(printf '%s' "$CORE_PKG" | tr '-' '_')"
    local core_pfx="${CORE_PREFIX:-}"
    if [ -z "$core_pfx" ]; then
        core_pfx="$(python3 - "$core_ident" <<'PY'
import sys
s = sys.argv[1][:32].rstrip("_")
print(s)
PY
)"
    fi
    validate_prefix "$core_pfx"

    local tmp_root="${TMPDIR:-/tmp}"
    tmp_root="${tmp_root%/}"
    SHADOW_TMP="$(mktemp -d "${tmp_root}/aspf-ios-shadow.XXXXXX")"
    local shadow_blood="$SHADOW_TMP/blood"
    mkdir -p "$shadow_blood/packages"

    local closure_file="$SHADOW_TMP/closure_pkgs.txt"
    python3 -B - "$BLOOD_DIR" "$CORE_PKG" "$closure_file" <<'PY'
import glob, os, re, sys

blood_dir, core_pkg, out_file = sys.argv[1:4]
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

root_name = dir_to_name.get(core_pkg, core_pkg)
if root_name not in pkgs:
    sys.stderr.write(f"error: could not parse package metadata for {core_pkg}\n")
    sys.exit(1)

seen = set()
stack = [root_name]
while stack:
    cur = stack.pop()
    if cur in seen or cur not in pkgs:
        continue
    seen.add(cur)
    stack.extend(pkgs[cur][1])

dirs = sorted({pkgs[n][0] for n in seen})
with open(out_file, "w", encoding="utf-8") as fh:
    for d in dirs:
        fh.write(d + "\n")
sys.stderr.write(
    f"[build_ios_staticlibs] pruned shadow workspace to {len(dirs)} / {len(pkgs)} package(s) for {core_pkg}\n"
)
PY

    echo "[build_ios_staticlibs] staging APFS-CoW shadow workspace in ${shadow_blood} (excluding .blood)" >&2
    local entry_name pkg_name
    while IFS= read -r entry_name; do
        case "$entry_name" in
            ""|"."|".."|".blood"|"packages") continue ;;
        esac
        clone_tree_entry "$BLOOD_DIR/$entry_name" "$shadow_blood/$entry_name"
    done <<EOF
$(ls -A "$BLOOD_DIR")
EOF

    while IFS= read -r pkg_name; do
        case "$pkg_name" in
            ""|"."|".."|".blood") continue ;;
        esac
        if [ ! -d "$BLOOD_DIR/packages/$pkg_name" ]; then
            continue
        fi
        if [ "$pkg_name" != "port-runner" ] && [ ! -e "$BLOOD_DIR/packages/$pkg_name/.blood" ]; then
            clone_tree_entry "$BLOOD_DIR/packages/$pkg_name" "$shadow_blood/packages/$pkg_name"
            continue
        fi
        mkdir -p "$shadow_blood/packages/$pkg_name"
        local sub_name
        while IFS= read -r sub_name; do
            case "$sub_name" in
                ""|"."|".."|".blood") continue ;;
            esac
            if [ "$pkg_name" = "port-runner" ] && [ "$sub_name" = "prebuilt" ]; then
                continue
            fi
            clone_tree_entry "$BLOOD_DIR/packages/$pkg_name/$sub_name" "$shadow_blood/packages/$pkg_name/$sub_name"
        done <<EOF_SUB
$(ls -A "$BLOOD_DIR/packages/$pkg_name")
EOF_SUB
    done < "$closure_file"

    local flags_out="$OUT_DIR/ios_link_flags.txt"
    python3 - "$shadow_blood" "$CORE_PKG" "$flags_out" <<'PY'
import glob, os, re, sys

shadow_blood, core_pkg, flags_out = sys.argv[1:4]

STRIP_KEYS = {"libs", "frameworks", "lib_dirs", "ld_flags"}
LINK_KEYS = {"common", "macos", "linux", "windows"}
MACOS_ONLY_FRAMEWORKS = {"AppKit", "Carbon", "IOKit"}
MACOS_ONLY_LIBS = {"pcap"}
SHARD_LIBS = {
    "wave4", "wave5a", "wave5b", "wave5c",
    "wkernel", "wntdll", "wuser32", "wwin32u", "wgdid2d", "wshell", "wole",
    "wcombase", "wwinstor", "wmf", "wcodecs", "waudio", "wgfx", "wnet",
    "wnetras", "wdotnet", "wdata", "wdiag", "wsysadmin",
    "aspf_cryptokit",
}

def skip_ws_and_comments(src, idx):
    n = len(src)
    while idx < n:
        ch = src[idx]
        if ch.isspace():
            idx += 1
        elif ch == "/" and idx + 1 < n and src[idx + 1] == "/":
            nl = src.find("\n", idx + 2)
            idx = n if nl == -1 else nl + 1
        else:
            break
    return idx

def read_string(src, idx):
    assert src[idx] == '"'
    n = len(src)
    if src.startswith('"""', idx):
        end = src.find('"""', idx + 3)
        if end == -1:
            raise ValueError("unterminated triple-quoted string")
        return src[idx + 3:end], end + 3
    idx += 1
    out = []
    while idx < n:
        ch = src[idx]
        if ch == "\\" and idx + 1 < n:
            out.append(src[idx + 1])
            idx += 2
        elif ch == '"':
            return "".join(out), idx + 1
        else:
            out.append(ch)
            idx += 1
    raise ValueError("unterminated string literal")

def find_matching(src, idx, open_ch, close_ch):
    assert src[idx] == open_ch
    n = len(src)
    depth = 0
    while idx < n:
        ch = src[idx]
        if ch == "/" and idx + 1 < n and src[idx + 1] == "/":
            nl = src.find("\n", idx + 2)
            idx = n if nl == -1 else nl + 1
            continue
        if ch == '"':
            _, idx = read_string(src, idx)
            continue
        if ch == open_ch:
            depth += 1
        elif ch == close_ch:
            depth -= 1
            if depth == 0:
                return idx
        idx += 1
    raise ValueError(f"unterminated {open_ch}...{close_ch}")

def read_ident(src, idx):
    n = len(src)
    start = idx
    while idx < n and (src[idx].isalnum() or src[idx] == "_"):
        idx += 1
    return src[start:idx], idx

def extract_str_list(bracket_text):
    items = []
    idx = 0
    n = len(bracket_text)
    while idx < n:
        idx = skip_ws_and_comments(bracket_text, idx)
        if idx >= n:
            break
        if bracket_text[idx] == '"':
            val, idx = read_string(bracket_text, idx)
            items.append(val)
        else:
            idx += 1
    return items

def expand_span_to_blank_line(src, start, end):
    # Trim optional trailing comma/spaces on the same line, and drop the whole
    # line if nothing else remains on it.
    n = len(src)
    e = end
    while e < n and src[e] in " \t":
        e += 1
    if e < n and src[e] == ",":
        e += 1
    while e < n and src[e] in " \t":
        e += 1
    line_start = src.rfind("\n", 0, start) + 1
    if src[line_start:start].strip() == "" and (e == n or src[e] == "\n"):
        if e < n and src[e] == "\n":
            e += 1
        return line_start, e
    return start, e

def strip_link_body(body):
    extracted = {k: [] for k in STRIP_KEYS}
    removals = []
    idx = 0
    n = len(body)
    while idx < n:
        idx = skip_ws_and_comments(body, idx)
        if idx >= n:
            break
        if body[idx] == '"':
            _, idx = read_string(body, idx)
            continue
        if body[idx] in "{[(":
            pair = {"{": "}", "[": "]", "(": ")"}[body[idx]]
            idx = find_matching(body, idx, body[idx], pair) + 1
            continue
        ident, next_idx = read_ident(body, idx)
        if not ident:
            idx += 1
            continue
        after_ident = skip_ws_and_comments(body, next_idx)
        if ident in STRIP_KEYS and after_ident < n and body[after_ident] == ":":
            val_start = skip_ws_and_comments(body, after_ident + 1)
            if val_start < n and body[val_start] == "[":
                val_end = find_matching(body, val_start, "[", "]")
                extracted[ident].extend(extract_str_list(body[val_start + 1:val_end]))
                removals.append(expand_span_to_blank_line(body, idx, val_end + 1))
                idx = val_end + 1
                continue
        idx = next_idx
    if not removals:
        return body, extracted, False
    out = []
    cur = 0
    for s, e in removals:
        if s < cur:
            s = cur
        out.append(body[cur:s])
        cur = e
    out.append(body[cur:])
    return "".join(out), extracted, True

def strip_manifest(src):
    collected_fw = []
    collected_libs = []
    changed = False
    n = len(src)
    idx = 0
    ffi_spans = []
    while idx < n:
        idx = skip_ws_and_comments(src, idx)
        if idx >= n:
            break
        if src[idx] == '"':
            _, idx = read_string(src, idx)
            continue
        ident, next_idx = read_ident(src, idx)
        if ident == "ffi":
            c_idx = skip_ws_and_comments(src, next_idx)
            if c_idx < n and src[c_idx] == ":":
                t_idx = skip_ws_and_comments(src, c_idx + 1)
                t_name, after_t = read_ident(src, t_idx)
                b_idx = skip_ws_and_comments(src, after_t)
                if t_name == "Ffi" and b_idx < n and src[b_idx] == "{":
                    b_end = find_matching(src, b_idx, "{", "}")
                    ffi_spans.append((b_idx + 1, b_end))
                    idx = b_end + 1
                    continue
        idx = next_idx if ident else idx + 1

    if not ffi_spans:
        return src, collected_fw, collected_libs, False

    new_parts = []
    cursor = 0
    for ffi_start, ffi_end in ffi_spans:
        ffi_body = src[ffi_start:ffi_end]
        j = 0
        m = len(ffi_body)
        edits = []
        while j < m:
            j = skip_ws_and_comments(ffi_body, j)
            if j >= m:
                break
            if ffi_body[j] == '"':
                _, j = read_string(ffi_body, j)
                continue
            if ffi_body[j] in "{[(":
                pair = {"{": "}", "[": "]", "(": ")"}[ffi_body[j]]
                j = find_matching(ffi_body, j, ffi_body[j], pair) + 1
                continue
            os_key, after_k = read_ident(ffi_body, j)
            if not os_key:
                j += 1
                continue
            c_idx = skip_ws_and_comments(ffi_body, after_k)
            if os_key in LINK_KEYS and c_idx < m and ffi_body[c_idx] == ":":
                l_idx = skip_ws_and_comments(ffi_body, c_idx + 1)
                l_name, after_l = read_ident(ffi_body, l_idx)
                b_idx = skip_ws_and_comments(ffi_body, after_l)
                if l_name == "Link" and b_idx < m and ffi_body[b_idx] == "{":
                    b_end = find_matching(ffi_body, b_idx, "{", "}")
                    inner = ffi_body[b_idx + 1:b_end]
                    stripped_inner, ext, did = strip_link_body(inner)
                    if os_key in ("common", "macos"):
                        collected_fw.extend(ext["frameworks"])
                        collected_libs.extend(ext["libs"])
                    if did:
                        changed = True
                        # Drop now-empty `<os>: Link {}` block so manifest stays tidy.
                        rem_pos = skip_ws_and_comments(stripped_inner, 0)
                        if rem_pos >= len(stripped_inner):
                            s, e = expand_span_to_blank_line(ffi_body, j, b_end + 1)
                            edits.append((s, e, ""))
                        else:
                            edits.append((b_idx + 1, b_end, stripped_inner))
                    j = b_end + 1
                    continue
            j = after_k
        if edits:
            rebuilt = []
            c2 = 0
            for s, e, rep in edits:
                rebuilt.append(ffi_body[c2:s])
                rebuilt.append(rep)
                c2 = e
            rebuilt.append(ffi_body[c2:])
            new_parts.append(src[cursor:ffi_start])
            new_parts.append("".join(rebuilt))
            cursor = ffi_end
    new_parts.append(src[cursor:])
    return "".join(new_parts), collected_fw, collected_libs, changed

def parse_pkg_meta(src):
    # Strip `//` comments for simple `name:` and `deps: [...]` extraction.
    no_comments = "\n".join(l for l in src.splitlines() if not l.lstrip().startswith("//"))
    nm_match = re.search(r'^\s*name:\s*"([^"]+)"', no_comments, re.M)
    pkg_name = nm_match.group(1) if nm_match else ""
    deps = []
    dm = re.search(r'^\s*deps:\s*\[', no_comments, re.M)
    if dm:
        end = find_matching(no_comments, dm.end() - 1, "[", "]")
        deps = re.findall(r'name:\s*"([^"]+)"', no_comments[dm.end():end])
    return pkg_name, deps

pkgs = {}
dir_to_name = {}
stripped_count = 0
for manifest_file in sorted(glob.glob(os.path.join(shadow_blood, "packages", "*", "package.blood"))):
    pkg_dir = os.path.basename(os.path.dirname(manifest_file))
    with open(manifest_file, "r", encoding="utf-8") as fh:
        raw = fh.read()
    pkg_name, deps = parse_pkg_meta(raw)
    updated, fws, libs, did_change = strip_manifest(raw)
    if did_change:
        with open(manifest_file, "w", encoding="utf-8") as fh:
            fh.write(updated)
        stripped_count += 1
        # Verify zero stripped keys remain uncommented inside `Link` blocks.
        _, fws2, libs2, did2 = strip_manifest(updated)
        if did2 or fws2 or libs2:
            sys.stderr.write(f"error: residual link flags left in {manifest_file}\n")
            sys.exit(1)
    if pkg_name:
        pkgs[pkg_name] = {"dir": pkg_dir, "deps": deps, "fw": fws, "libs": libs}
        dir_to_name[pkg_dir] = pkg_name

root_name = dir_to_name.get(core_pkg, core_pkg)
if root_name not in pkgs:
    sys.stderr.write(f"error: could not parse package metadata for {core_pkg}\n")
    sys.exit(1)

seen = set()
stack = [root_name]
all_fw = set()
all_libs = set()
while stack:
    cur = stack.pop()
    if cur in seen or cur not in pkgs:
        continue
    seen.add(cur)
    info = pkgs[cur]
    for fw in info["fw"]:
        if fw not in MACOS_ONLY_FRAMEWORKS:
            all_fw.add(fw)
    for lib in info["libs"]:
        if lib not in SHARD_LIBS and lib not in MACOS_ONLY_LIBS:
            all_libs.add(lib)
    stack.extend(info["deps"])

if core_pkg in ("port-runner", "port-ios-host"):
    # Swift `ios/PortHost` UIKit/AVFAudio host frameworks plus CoreText for `win32-d2d`.
    all_fw.add("CoreText")
    all_fw.add("UIKit")
    all_fw.add("AVFAudio")

# Deterministic ordering with `Network`, graphics, UI, audio, media, input, and crypto grouped cleanly.
preferred_fw_order = [
    "Network", "Metal", "MetalFX", "QuartzCore", "CoreGraphics", "CoreText", "UIKit",
    "Foundation", "CoreFoundation", "AudioToolbox", "CoreAudio", "AVFoundation",
    "AVFAudio", "VideoToolbox", "CoreVideo", "CoreMedia", "GameController",
    "CoreHaptics", "Security", "CryptoKit", "Accelerate",
]
ordered_fw = [fw for fw in preferred_fw_order if fw in all_fw]
ordered_fw.extend(sorted(all_fw - set(ordered_fw)))

preferred_lib_order = ["z", "resolv"]
ordered_libs = [lb for lb in preferred_lib_order if lb in all_libs]
ordered_libs.extend(sorted(all_libs - set(ordered_libs)))

lines = []
for fw in ordered_fw:
    lines.append("-framework")
    lines.append(fw)
for lb in ordered_libs:
    lines.append(f"-l{lb}")

with open(flags_out, "w", encoding="utf-8") as fh:
    if lines:
        fh.write("\n".join(lines) + "\n")

sys.stderr.write(
    f"[build_ios_staticlibs] stripped {stripped_count} manifest(s); "
    f"closure={len(seen)} pkg(s); wrote {len(ordered_fw)} framework(s) and "
    f"{len(ordered_libs)} lib(s) to {os.path.basename(flags_out)}\n"
)
PY

    if [ "$STRIP_ONLY" -eq 1 ]; then
        echo "[build_ios_staticlibs] --strip-only complete; skipped blood build for ${CORE_PKG}" >&2
        return 0
    fi

    local shadow_db="$SHADOW_TMP/blood-db"
    local out_a="$OUT_DIR/lib${core_ident}_ios.a"
    (
        cd "$shadow_blood"
        cmd=("$BLOOD" --db "$shadow_db" build "packages/${CORE_PKG}" --emit staticlib --rt-prefix "$core_pfx" --target "$TARGET_TRIPLE" "$PROFILE")
        if [ -n "$OPT_LEVEL" ]; then
            cmd+=(--opt "$OPT_LEVEL")
        fi
        if [ -n "$LTO_MODE" ]; then
            cmd+=(--lto "$LTO_MODE")
        fi
        cmd+=(-o "$out_a")
        echo "[build_ios_staticlibs] build core ${CORE_PKG} (${core_pfx}, ${TARGET_TRIPLE}, ${PROFILE#--}) -> lib${core_ident}_ios.a" >&2
        BLOOD_DB="$shadow_db" "${cmd[@]}"
    )
    globalize_static_aot_symbols "$out_a"
    local bytes
    bytes="$(wc -c < "$out_a" | tr -d '[:space:]')"
    echo "[build_ios_staticlibs] built lib${core_ident}_ios.a (${bytes} bytes)" >&2
}

build_cryptokit_staticlib() {
    local ck_dir="$BLOOD_DIR/native/cryptokit"
    local tmp_root="${TMPDIR:-/tmp}"
    tmp_root="${tmp_root%/}"
    CK_TMP="$(mktemp -d "${tmp_root}/aspf-ios-ck.XXXXXX")"
    local obj="$CK_TMP/aspf_cryptokit.o"
    local out_a="$OUT_DIR/libaspf_cryptokit.a"
    local stamp_file="$OUT_DIR/.libaspf_cryptokit.a.stamp"
    local triple="arm64-apple-ios${MINOS}"
    if [ "$SDK_NAME" = "iphonesimulator" ]; then
        triple="arm64-apple-ios${MINOS}-simulator"
    fi
    local sdk_path swiftc_ver ck_stamp
    sdk_path="$(xcrun --sdk "$SDK_NAME" --show-sdk-path)"
    swiftc_ver="$(xcrun swiftc --version 2>/dev/null | head -n 1 || true)"
    ck_stamp="$(python3 -B - "$triple" "$sdk_path" "$swiftc_ver" "$ck_dir/aspf_cryptokit.swift" "$ck_dir/aspf_tls13.swift" <<'PY'
import hashlib, os, sys
h = hashlib.sha256()
h.update(b"cryptokit-ios-v1\0")
for s in sys.argv[1:4]:
    h.update(s.encode("utf-8", "replace") + b"\0")
for fp in sys.argv[4:]:
    h.update(os.path.basename(fp).encode("utf-8", "replace") + b"\0")
    with open(fp, "rb") as fh:
        h.update(fh.read())
    h.update(b"\0")
print(h.hexdigest())
PY
)"
    if [ "$REBUILD_SHARDS" -eq 0 ] && [ -s "$out_a" ] && [ -f "$stamp_file" ] && [ "$(cat "$stamp_file" 2>/dev/null || true)" = "$ck_stamp" ]; then
        rm -f "$OUT_DIR/libaspf_cryptokit.dylib"
        echo "[build_ios_staticlibs] cached libaspf_cryptokit.a (${triple})" >&2
        return 0
    fi
    xcrun swiftc -parse-as-library -whole-module-optimization -O \
        -module-name AspfCryptoKit \
        -target "$triple" -sdk "$sdk_path" \
        "$ck_dir/aspf_cryptokit.swift" "$ck_dir/aspf_tls13.swift" \
        -emit-object -o "$obj"
    rm -f "$out_a" "$OUT_DIR/libaspf_cryptokit.dylib"
    xcrun ar rcs "$out_a" "$obj"
    write_stamp "$out_a" "$ck_stamp"
    local bytes
    bytes="$(wc -c < "$out_a" | tr -d '[:space:]')"
    echo "[build_ios_staticlibs] built libaspf_cryptokit.a (${bytes} bytes, ${triple})" >&2
}

if [ "$RUN_SHARDS" -eq 1 ]; then
    build_real_shards
    compile_shard_stubs
fi

if [ "$STRIP_ONLY" -eq 0 ]; then
    build_cryptokit_staticlib
fi

if [ "$BUILD_CORE" -eq 1 ]; then
    build_core_shadow
fi
