#!/usr/bin/env bash
# Invoke the Blood `port-factory` CLI (formerly `cargo opsdb`).
#
# Resolution order:
#   1. $PORT_FACTORY (when set and executable; fails if set to a non-executable path)
#   2. $ROOT/out/port-factory (unless PORT_FACTORY_REBUILD=1)
#   3. `port-factory` found on PATH (unless PORT_FACTORY_REBUILD=1)
#   4. Build `port_factory.main --release --opt s` from `blood/` using an isolated
#      BLOOD_DB (${PORT_FACTORY_DB:-${TMPDIR:-/tmp}/aspf-port-factory-db-<hash>},
#      never `blood/.blood`) and execute the built binary.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"

if [[ -n "${PORT_FACTORY:-}" ]]; then
    if [[ ! -x "$PORT_FACTORY" ]]; then
        echo "error: PORT_FACTORY='$PORT_FACTORY' is not executable" >&2
        exit 1
    fi
    exec "$PORT_FACTORY" "$@"
fi

if [[ "${PORT_FACTORY_REBUILD:-0}" != "1" ]] && [[ -x "$ROOT/out/port-factory" ]]; then
    exec "$ROOT/out/port-factory" "$@"
fi

if [[ "${PORT_FACTORY_REBUILD:-0}" != "1" ]] && command -v port-factory >/dev/null 2>&1; then
    exec "$(command -v port-factory)" "$@"
fi

BLOOD="${BLOOD:-blood}"
if ! command -v "$BLOOD" >/dev/null 2>&1; then
    echo "error: '$BLOOD' not found on PATH; install blood 0.0.26 or set PORT_FACTORY=/path/to/port-factory" >&2
    exit 1
fi

TMP_ROOT="${TMPDIR:-/tmp}"
TMP_ROOT="${TMP_ROOT%/}"
REPO_TAG="$(printf '%s' "$ROOT" | cksum | awk '{print $1}')"
DB_RAW="${PORT_FACTORY_DB:-$TMP_ROOT/aspf-port-factory-db-$REPO_TAG}"
case "$DB_RAW" in
    /*) DB_DIR="$DB_RAW" ;;
    *)  DB_DIR="$PWD/$DB_RAW" ;;
esac
if [[ "$DB_DIR" == "$ROOT/blood/.blood" || "$DB_DIR" == "$ROOT/blood/.blood/" ]]; then
    echo "error: PORT_FACTORY_DB must be an isolated directory, not blood/.blood" >&2
    exit 2
fi

BIN_OUT="${PORT_FACTORY_BIN_OUT:-${DB_DIR%/}-port-factory}"
case "$BIN_OUT" in
    /*) ;;
    *)  BIN_OUT="$PWD/$BIN_OUT" ;;
esac

mkdir -p "$(dirname "$DB_DIR")" "$(dirname "$BIN_OUT")"
if [[ "${PORT_FACTORY_REBUILD:-0}" == "1" || ! -x "$BIN_OUT" ]]; then
    TMP_BIN="$(mktemp "$(dirname "$BIN_OUT")/.port-factory.XXXXXXXX")"
    trap 'rm -f "$TMP_BIN"' EXIT
    echo "[opsdb] building port_factory.main --release --opt s (db: $DB_DIR)" >&2
    (
        cd "$ROOT/blood"
        BLOOD_DB="$DB_DIR" "$BLOOD" --db "$DB_DIR" build port_factory.main --release --opt s -o "$TMP_BIN"
    )
    chmod 755 "$TMP_BIN"
    mv -f "$TMP_BIN" "$BIN_OUT"
    trap - EXIT
fi

exec "$BIN_OUT" "$@"
