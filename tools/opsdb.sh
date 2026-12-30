#!/usr/bin/env bash
# Invoke the Blood `port-factory` CLI.
#
# Resolution order:
#   1. $PORT_FACTORY (explicit executable)
#   2. Source checkout: verify/build the local release with the shared helper.
#   3. Tools-only deployment: packaged out binary or PATH entry.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"

if [[ -n "${PORT_FACTORY:-}" ]]; then
    if [[ ! -x "$PORT_FACTORY" ]]; then
        echo "error: PORT_FACTORY='$PORT_FACTORY' is not executable" >&2
        exit 1
    fi
    exec "$PORT_FACTORY" "$@"
fi

# An installed CLI can read an older schema. Only fall back to an unstamped
# executable outside a source checkout, or use an explicit PORT_FACTORY override.
if [[ "${PORT_FACTORY_REBUILD:-0}" != 1 && ! -f "$ROOT/blood/workspace.blood" ]]; then
    if [[ -x "$ROOT/out/port-factory" ]]; then exec "$ROOT/out/port-factory" "$@"; fi
    if command -v port-factory >/dev/null 2>&1; then exec port-factory "$@"; fi
fi
bin="${PORT_FACTORY_BIN_OUT:-$ROOT/out/port-factory}"
[[ "$bin" == /* ]] || bin="$PWD/$bin"
if [[ "${PORT_FACTORY_REBUILD:-0}" == 1 ]]; then
    "$ROOT/scripts/build_port_factory.sh"
else
    "$ROOT/scripts/build_port_factory.sh" --if-needed
fi
exec "$bin" "$@"
