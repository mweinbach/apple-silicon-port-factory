#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
# Deterministic per-checkout, per-profile Blood store path helper and cleanup tool.
#
# Prevents parallel agents/worktrees from colliding on shared literal paths like
# `/tmp/aspf-test-db` and keeps `check`, `lint`, `test`, `rtest`, `runner`, and
# `opt-s` profiles strictly isolated (never using `blood/.blood`).
#
# Written for Bash 3.2+ and zsh compatibility (no `path` variable, no bash-4+ features).
#
# Usage:
#   scripts/blood_db.sh path <profile> [--slot <name>] [--repo <dir>] [--mkdir]
#   scripts/blood_db.sh clean [--repo <dir>] [--dry-run]
#   scripts/blood_db.sh prune [--max-age-days N] [--dry-run] [--no-shared-cache] [--repo <dir>]
#   scripts/blood_db.sh status [--repo <dir>]
set -euo pipefail

usage() {
    sed -n '10,16p' "$0" | sed 's/^# \{0,1\}//' >&2
    exit 2
}

canon_dir() {
    (cd "$1" 2>/dev/null && pwd -P)
}

resolve_repo_root() {
    local override="$1"
    if [ -n "$override" ]; then
        if [ ! -d "$override" ]; then
            echo "error: repo directory not found: $override" >&2
            exit 2
        fi
        canon_dir "$override"
        return 0
    fi
    if [ -n "${ASPF_REPO_ROOT:-}" ] && [ -d "$ASPF_REPO_ROOT" ]; then
        canon_dir "$ASPF_REPO_ROOT"
        return 0
    fi
    local top=""
    if top="$(git rev-parse --show-toplevel 2>/dev/null)" && [ -n "$top" ]; then
        canon_dir "$top"
        return 0
    fi
    canon_dir "$(dirname "$0")/.."
}

repo_tag_for() {
    printf '%s' "$1" | cksum | awk '{print $1}'
}

validate_token() {
    local label="$1"
    local val="$2"
    if ! printf '%s' "$val" | grep -qE '^[A-Za-z0-9][A-Za-z0-9_-]{0,47}$'; then
        echo "error: invalid ${label} '${val}' (expected [A-Za-z0-9][A-Za-z0-9_-]{0,47})" >&2
        exit 2
    fi
}

tmp_base() {
    local raw="${ASPF_BLOOD_TMP:-${TMPDIR:-/tmp}}"
    raw="${raw%/}"
    if [ -z "$raw" ]; then
        raw="/tmp"
    fi
    printf '%s\n' "$raw"
}

[ $# -ge 1 ] || usage
SUBCMD="$1"
shift

case "$SUBCMD" in
    -h|--help)
        usage
        ;;
    path)
        [ $# -ge 1 ] || { echo "error: path requires <profile>" >&2; usage; }
        PROFILE="$1"
        shift
        SLOT=""
        REPO_OVERRIDE=""
        DO_MKDIR=0
        while [ $# -gt 0 ]; do
            case "$1" in
                --slot)
                    [ $# -ge 2 ] || usage
                    SLOT="$2"
                    shift 2
                    ;;
                --slot=*)
                    SLOT="${1#--slot=}"
                    shift
                    ;;
                --repo)
                    [ $# -ge 2 ] || usage
                    REPO_OVERRIDE="$2"
                    shift 2
                    ;;
                --repo=*)
                    REPO_OVERRIDE="${1#--repo=}"
                    shift
                    ;;
                --mkdir)
                    DO_MKDIR=1
                    shift
                    ;;
                -h|--help) usage ;;
                *) echo "error: unknown option '$1'" >&2; usage ;;
            esac
        done
        validate_token "profile" "$PROFILE"
        if [ -n "$SLOT" ]; then
            validate_token "slot" "$SLOT"
        fi
        ROOT="$(resolve_repo_root "$REPO_OVERRIDE")"
        TAG="$(repo_tag_for "$ROOT")"
        BASE="$(tmp_base)"
        GROUP_DIR="${BASE}/aspf-db-${TAG}"
        LEAF="$PROFILE"
        if [ -n "$SLOT" ]; then
            LEAF="${PROFILE}--${SLOT}"
        fi
        DB_OUT="${GROUP_DIR}/${LEAF}"
        if [ "$DB_OUT" = "${ROOT}/blood/.blood" ] || [ "$DB_OUT" = "${ROOT}/.blood" ]; then
            echo "error: refusing to use in-tree .blood directory: ${DB_OUT}" >&2
            exit 2
        fi
        if [ "$DO_MKDIR" -eq 1 ]; then
            mkdir -p "$DB_OUT"
            printf '%s\n' "$ROOT" > "${GROUP_DIR}/.checkout-root"
        fi
        printf '%s\n' "$DB_OUT"
        ;;
    clean)
        REPO_OVERRIDE=""
        DRY_RUN=0
        while [ $# -gt 0 ]; do
            case "$1" in
                --repo)
                    [ $# -ge 2 ] || usage
                    REPO_OVERRIDE="$2"
                    shift 2
                    ;;
                --repo=*)
                    REPO_OVERRIDE="${1#--repo=}"
                    shift
                    ;;
                --dry-run)
                    DRY_RUN=1
                    shift
                    ;;
                -h|--help) usage ;;
                *) echo "error: unknown option '$1'" >&2; usage ;;
            esac
        done
        ROOT="$(resolve_repo_root "$REPO_OVERRIDE")"
        TAG="$(repo_tag_for "$ROOT")"
        BASE="$(tmp_base)"
        removed=0
        for target in \
            "${BASE}/aspf-db-${TAG}" \
            "${BASE}/aspf-port-factory-db-${TAG}" \
            "${BASE}/aspf-port-factory-db-${TAG}-port-factory"; do
            if [ -e "$target" ] || [ -L "$target" ]; then
                size="$(du -sh "$target" 2>/dev/null | awk '{print $1}')"
                if [ "$DRY_RUN" -eq 1 ]; then
                    echo "[dry-run] would remove ${target} (${size:-unknown})"
                else
                    rm -rf "$target"
                    echo "removed ${target} (${size:-unknown})"
                fi
                removed=$((removed + 1))
            fi
        done
        if [ "$removed" -eq 0 ]; then
            echo "no isolated Blood stores to clean for ${ROOT} (tag ${TAG})"
        fi
        ;;
    prune)
        REPO_OVERRIDE=""
        MAX_AGE_DAYS=7
        DRY_RUN=0
        PRUNE_SHARED=1
        while [ $# -gt 0 ]; do
            case "$1" in
                --repo)
                    [ $# -ge 2 ] || usage
                    REPO_OVERRIDE="$2"
                    shift 2
                    ;;
                --repo=*)
                    REPO_OVERRIDE="${1#--repo=}"
                    shift
                    ;;
                --max-age-days)
                    [ $# -ge 2 ] || usage
                    MAX_AGE_DAYS="$2"
                    shift 2
                    ;;
                --max-age-days=*)
                    MAX_AGE_DAYS="${1#--max-age-days=}"
                    shift
                    ;;
                --dry-run)
                    DRY_RUN=1
                    shift
                    ;;
                --no-shared-cache)
                    PRUNE_SHARED=0
                    shift
                    ;;
                -h|--help) usage ;;
                *) echo "error: unknown option '$1'" >&2; usage ;;
            esac
        done
        if ! printf '%s' "$MAX_AGE_DAYS" | grep -qE '^[0-9]+$'; then
            echo "error: --max-age-days must be a non-negative integer (got '${MAX_AGE_DAYS}')" >&2
            exit 2
        fi
        ROOT="$(resolve_repo_root "$REPO_OVERRIDE")"
        CUR_TAG="$(repo_tag_for "$ROOT")"
        BASE="$(tmp_base)"
        python3 -B - "$BASE" "$CUR_TAG" "$MAX_AGE_DAYS" "$DRY_RUN" <<'PY'
import glob, os, shutil, sys, time

base, cur_tag, max_age_days, dry_run = sys.argv[1], sys.argv[2], int(sys.argv[3]), sys.argv[4] == "1"
cutoff = time.time() - max_age_days * 86400.0

def newest_mtime(entry):
    try:
        newest = os.lstat(entry).st_mtime
    except OSError:
        return 0.0
    if not os.path.isdir(entry) or os.path.islink(entry):
        return newest
    base_depth = entry.rstrip("/").count(os.sep)
    for cur, dirs, files in os.walk(entry):
        depth = cur.count(os.sep) - base_depth
        for name in dirs + files:
            try:
                mt = os.lstat(os.path.join(cur, name)).st_mtime
                if mt > newest:
                    newest = mt
            except OSError:
                pass
        if depth >= 3:
            dirs[:] = []
    return newest

def recorded_roots(entry):
    roots = []
    marker = os.path.join(entry, ".checkout-root")
    if os.path.isfile(marker):
        try:
            txt = open(marker, encoding="utf-8", errors="ignore").read().strip()
            if txt:
                roots.append(txt)
        except OSError:
            pass
    for pat in (
        os.path.join(entry, "k2-cache", "checkout-root.*"),
        os.path.join(entry, "*", "k2-cache", "checkout-root.*"),
    ):
        for f in glob.glob(pat):
            try:
                txt = open(f, encoding="utf-8", errors="ignore").read().strip()
                if txt:
                    roots.append(txt)
            except OSError:
                pass
    return roots

def entry_size_mb(entry):
    if os.path.islink(entry):
        return 0.0
    if os.path.isfile(entry):
        try:
            return os.path.getsize(entry) / (1024.0 * 1024.0)
        except OSError:
            return 0.0
    total = 0
    for cur, _, files in os.walk(entry):
        for fn in files:
            try:
                total += os.lstat(os.path.join(cur, fn)).st_size
            except OSError:
                pass
    return total / (1024.0 * 1024.0)

candidates = sorted(
    set(glob.glob(os.path.join(base, "aspf-db-*")))
    | set(glob.glob(os.path.join(base, "aspf-port-factory-db-*")))
)
count = 0
for entry in candidates:
    bn = os.path.basename(entry)
    if bn.endswith("-port-factory"):
        continue
    if bn == f"aspf-db-{cur_tag}" or bn == f"aspf-port-factory-db-{cur_tag}":
        continue
    roots = recorded_roots(entry)
    reason = None
    if roots and all(not os.path.exists(r) for r in roots):
        reason = "orphaned checkout"
    elif newest_mtime(entry) < cutoff:
        reason = f"older than {max_age_days}d"
    if not reason:
        continue
    mb = entry_size_mb(entry)
    targets = [entry]
    if bn.startswith("aspf-port-factory-db-"):
        sib = entry + "-port-factory"
        if os.path.exists(sib) or os.path.islink(sib):
            mb += entry_size_mb(sib)
            targets.append(sib)
    for t in targets:
        if dry_run:
            print(f"[dry-run] would prune {t} ({reason}, {mb:.1f} MiB)")
        else:
            if os.path.isdir(t) and not os.path.islink(t):
                shutil.rmtree(t, ignore_errors=True)
            else:
                try:
                    os.unlink(t)
                except OSError:
                    pass
            print(f"pruned {t} ({reason}, {mb:.1f} MiB)")
    count += 1
if count == 0:
    print(f"no stale Blood stores found in {base}")
PY
        if [ "$PRUNE_SHARED" -eq 1 ]; then
            BLOOD_BIN="${BLOOD:-blood}"
            if command -v "$BLOOD_BIN" >/dev/null 2>&1; then
                max_gb="${BLOOD_CACHE_MAX_GB:-32}"
                if [ "$DRY_RUN" -eq 1 ]; then
                    "$BLOOD_BIN" cache prune --max-gb "$max_gb" --dry-run || true
                else
                    "$BLOOD_BIN" cache prune --max-gb "$max_gb" || true
                fi
            fi
        fi
        ;;
    status)
        REPO_OVERRIDE=""
        while [ $# -gt 0 ]; do
            case "$1" in
                --repo)
                    [ $# -ge 2 ] || usage
                    REPO_OVERRIDE="$2"
                    shift 2
                    ;;
                --repo=*)
                    REPO_OVERRIDE="${1#--repo=}"
                    shift
                    ;;
                -h|--help) usage ;;
                *) echo "error: unknown option '$1'" >&2; usage ;;
            esac
        done
        ROOT="$(resolve_repo_root "$REPO_OVERRIDE")"
        TAG="$(repo_tag_for "$ROOT")"
        BASE="$(tmp_base)"
        echo "repo: ${ROOT}"
        echo "tag:  ${TAG}"
        echo "base: ${BASE}/aspf-db-${TAG}"
        for target in \
            "${BASE}/aspf-db-${TAG}" \
            "${BASE}/aspf-port-factory-db-${TAG}" \
            "${BASE}/aspf-port-factory-db-${TAG}-port-factory"; do
            if [ -e "$target" ]; then
                size="$(du -sh "$target" 2>/dev/null | awk '{print $1}')"
                printf '  present  %s (%s)\n' "$target" "${size:-unknown}"
            else
                printf '  absent   %s\n' "$target"
            fi
        done
        if [ -d "${HOME:-}/.cache/blood" ]; then
            csize="$(du -sh "${HOME}/.cache/blood" 2>/dev/null | awk '{print $1}')"
            printf '  shared   %s (%s; cap=%s GiB)\n' "${HOME}/.cache/blood" "${csize:-unknown}" "${BLOOD_CACHE_MAX_GB:-10 (default)}"
        fi
        ;;
    *)
        echo "error: unknown subcommand '${SUBCMD}'" >&2
        usage
        ;;
esac
