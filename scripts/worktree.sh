#!/usr/bin/env bash
# Worktree environment bootstrap and settle cleanup for T3 Code (and manual git worktrees).
#
# Links gitignored, read-mostly local references from the primary checkout into a
# linked git worktree without duplicating them:
#   - third_party/              (optional Wwise Vorbis codebooks, DirectX/middleware refs)
#   - .agents/mcp_config.json   (local machine MCP config, if present)
#
# IMPORTANT — Blood 0.0.26 store isolation:
#   NEVER share a `BLOOD_DB` (`.blood/`) directory across worktrees, and NEVER reuse a
#   `BLOOD_DB` store for `blood test` after running `blood lint`. Always pass an isolated
#   `--db <dir>` (e.g. under `$TMPDIR` or `/private/tmp`) per worktree and per profile.
#   `blood/packages/port-runner/prebuilt/` also stays local to each worktree.
#
# Usage:
#   ./scripts/worktree.sh setup    # link gitignored refs and check host prerequisites
#   ./scripts/worktree.sh clean    # remove linked worktree's local .blood/ and prebuilt/ (no-op on primary)
#   ./scripts/worktree.sh status   # inspect resolved paths, worktree links, and local Blood caches
set -euo pipefail

ok()   { printf '  [ok]   %s\n' "$*"; }
note() { printf '  [info] %s\n' "$*"; }
warn() { printf '  [warn] %s\n' "$*"; }

canon_dir() {
    (cd "$1" 2>/dev/null && pwd -P)
}

resolve_roots() {
    local wt_raw="${T3CODE_WORKTREE_PATH:-}"
    if [[ -z "$wt_raw" ]]; then
        wt_raw="$(git rev-parse --show-toplevel 2>/dev/null || pwd)"
    fi
    WORKTREE_ROOT="$(canon_dir "$wt_raw")"

    local main_raw="${T3CODE_PROJECT_ROOT:-${T3_PROJECT_ROOT:-}}"
    if [[ -n "$main_raw" && -d "$main_raw" ]]; then
        MAIN_ROOT="$(canon_dir "$main_raw")"
    else
        local common_dir
        common_dir="$(git -C "$WORKTREE_ROOT" rev-parse --path-format=absolute --git-common-dir 2>/dev/null || true)"
        if [[ -n "$common_dir" && "$(basename "$common_dir")" == ".git" ]]; then
            MAIN_ROOT="$(canon_dir "$(dirname "$common_dir")")"
        else
            MAIN_ROOT="$WORKTREE_ROOT"
        fi
    fi

    IS_LINKED_WORKTREE=0
    if [[ -f "$WORKTREE_ROOT/.git" && "$WORKTREE_ROOT" != "$MAIN_ROOT" ]]; then
        IS_LINKED_WORKTREE=1
    fi
}

# Link a gitignored path from MAIN_ROOT into WORKTREE_ROOT.
# Never overwrites a real (non-symlink) path in the worktree and never touches git-tracked paths.
link_shared() {
    local rel="$1"
    local kind="$2" # file | dir
    local src="$MAIN_ROOT/$rel"
    local dst="$WORKTREE_ROOT/$rel"

    if [[ "$kind" == "dir" ]]; then
        if [[ ! -d "$src" ]]; then
            return 1
        fi
    else
        if [[ ! -f "$src" ]]; then
            return 1
        fi
    fi

    if [[ -n "$(git -C "$WORKTREE_ROOT" ls-files -- "$rel" 2>/dev/null)" ]]; then
        note "skip $rel (tracked by git on this branch)"
        return 0
    fi

    if [[ -e "$dst" && ! -L "$dst" ]]; then
        note "keep local $rel (already exists in worktree)"
        return 0
    fi

    mkdir -p "$(dirname "$dst")"
    ln -sfn "$src" "$dst"

    if [[ "$kind" == "dir" ]] && [[ -n "$(git -C "$WORKTREE_ROOT" status --porcelain -- "$rel" 2>/dev/null)" ]]; then
        rm -f "$dst"
        if [[ "$rel" == "third_party" ]]; then
            mkdir -p "$dst"
            local child
            for child in "$src"/*; do
                [[ -e "$child" ]] || continue
                ln -sfn "$child" "$dst/$(basename "$child")"
            done
            ok "linked $rel/* -> $src/* (older .gitignore compatibility)"
        else
            note "skip $rel (directory symlink is not gitignored on this branch)"
        fi
        return 0
    fi

    ok "linked $rel -> $src"
    return 0
}

cmd_setup() {
    echo "=== Apple Silicon Port Factory — Worktree Setup ==="
    note "worktree: $WORKTREE_ROOT"
    note "primary:  $MAIN_ROOT"

    if [[ "$IS_LINKED_WORKTREE" -eq 0 ]]; then
        note "primary checkout detected; skipping cross-worktree symlinks"
    else
        if ! link_shared "third_party" "dir"; then
            warn "third_party/ not present in primary checkout (optional; run ./scripts/third_party.sh for Wwise Vorbis codebooks)"
        fi

        # Optional local machine agent MCP config (gitignored)
        link_shared ".agents/mcp_config.json" "file" || true
    fi

    # Non-blocking host environment checks
    local blood_bin="${BLOOD:-blood}"
    if command -v "$blood_bin" >/dev/null 2>&1; then
        ok "Blood toolchain: $("$blood_bin" --version 2>/dev/null | head -n 1)"
    else
        warn "blood not found on PATH (install blood 0.0.26 from https://github.com/anomalyco/blood/releases/tag/v0.0.26)"
    fi

    local msc=""
    local cand
    for cand in \
        "${METAL_IRCONVERTER_DYLIB:-}" \
        "$HOME/.local/opt/metal-shaderconverter/lib/libmetalirconverter.dylib" \
        "/opt/homebrew/lib/libmetalirconverter.dylib" \
        "/usr/local/lib/libmetalirconverter.dylib" \
        "/opt/metal-shaderconverter/lib/libmetalirconverter.dylib"; do
        if [[ -n "$cand" && -f "$cand" ]]; then
            msc="$cand"
            break
        fi
    done
    if [[ -n "$msc" ]]; then
        ok "Metal Shader Converter: $msc"
    else
        ok "Using the native shader converter (Apple MSC is optional for reference tests)"
    fi

    note "Keep BLOOD_DB isolated per worktree (never symlink or share .blood/ across worktrees, and never reuse a store after blood lint)"
    echo "Worktree ready."
}

clean_local_dir() {
    local rel="$1"
    local dir="$WORKTREE_ROOT/$rel"
    if [[ -L "$dir" ]]; then
        warn "$rel is a symlink; refusing to remove symlink target"
        return 0
    fi
    if [[ -d "$dir" ]]; then
        local size
        size="$(du -sh "$dir" 2>/dev/null | awk '{print $1}')"
        rm -rf "$dir"
        ok "removed worktree $rel (${size:-unknown} reclaimed)"
    else
        note "no worktree $rel directory to clean"
    fi
}

cmd_clean() {
    echo "=== Apple Silicon Port Factory — Worktree Build Cleanup ==="
    if [[ "$IS_LINKED_WORKTREE" -eq 0 ]]; then
        note "primary checkout detected ($WORKTREE_ROOT); refusing to clean local Blood caches"
        return 0
    fi

    clean_local_dir ".blood"
    clean_local_dir "blood/.blood"
    clean_local_dir "blood/packages/port-runner/prebuilt"

    if [[ -x "$WORKTREE_ROOT/scripts/blood_db.sh" ]]; then
        "$WORKTREE_ROOT/scripts/blood_db.sh" clean --repo "$WORKTREE_ROOT" | sed 's/^/  [info] /'
    else
        local tmp_root repo_tag target size
        tmp_root="${TMPDIR:-/tmp}"
        tmp_root="${tmp_root%/}"
        repo_tag="$(printf '%s' "$WORKTREE_ROOT" | cksum | awk '{print $1}')"
        for target in \
            "$tmp_root/aspf-db-$repo_tag" \
            "$tmp_root/aspf-port-factory-db-$repo_tag" \
            "$tmp_root/aspf-port-factory-db-$repo_tag-port-factory"; do
            if [[ -e "$target" && ! -L "$target" ]]; then
                size="$(du -sh "$target" 2>/dev/null | awk '{print $1}')"
                rm -rf "$target"
                ok "removed $target (${size:-unknown} reclaimed)"
            fi
        done
    fi
}

cmd_status() {
    echo "worktree: $WORKTREE_ROOT"
    echo "primary:  $MAIN_ROOT"
    echo "linked:   $IS_LINKED_WORKTREE"
    local rel
    for rel in \
        "third_party" \
        ".agents/mcp_config.json"; do
        local p="$WORKTREE_ROOT/$rel"
        if [[ -L "$p" ]]; then
            printf '  symlink  %s -> %s\n' "$rel" "$(readlink "$p")"
        elif [[ -e "$p" ]]; then
            printf '  local    %s\n' "$rel"
        else
            printf '  absent   %s\n' "$rel"
        fi
    done
    for rel in \
        ".blood" \
        "blood/.blood" \
        "blood/packages/port-runner/prebuilt"; do
        local p="$WORKTREE_ROOT/$rel"
        if [[ -L "$p" ]]; then
            printf '  warn     %s is a symlink -> %s (do not share BLOOD_DB across worktrees)\n' "$rel" "$(readlink "$p")"
        elif [[ -d "$p" ]]; then
            printf '  local    %s (%s)\n' "$rel" "$(du -sh "$p" 2>/dev/null | awk '{print $1}')"
        else
            printf '  absent   %s\n' "$rel"
        fi
    done
    local tmp_root repo_tag ext
    tmp_root="${ASPF_BLOOD_TMP:-${TMPDIR:-/tmp}}"
    tmp_root="${tmp_root%/}"
    repo_tag="$(printf '%s' "$WORKTREE_ROOT" | cksum | awk '{print $1}')"
    for ext in \
        "$tmp_root/aspf-db-$repo_tag" \
        "$tmp_root/aspf-port-factory-db-$repo_tag"; do
        if [[ -d "$ext" ]]; then
            printf '  store    %s (%s)\n' "$ext" "$(du -sh "$ext" 2>/dev/null | awk '{print $1}')"
        fi
    done
    if [[ -n "${BLOOD_DB:-}" ]]; then
        printf '  env      BLOOD_DB=%s\n' "$BLOOD_DB"
    else
        printf '  env      BLOOD_DB=(unset; pass --db <isolated-dir> per invocation)\n'
    fi
}

resolve_roots

case "${1:-setup}" in
    setup)  cmd_setup ;;
    clean)  cmd_clean ;;
    status) cmd_status ;;
    -h|--help)
        sed -n '2,19p' "$0"
        ;;
    *)
        echo "Usage: $0 [setup|clean|status]" >&2
        exit 2
        ;;
esac
