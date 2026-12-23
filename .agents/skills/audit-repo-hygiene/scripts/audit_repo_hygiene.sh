#!/usr/bin/env bash
# Thin wrapper around the canonical repository hygiene audit script.
set -euo pipefail
SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
exec "$SCRIPT_DIR/../../../../scripts/audit_repo_hygiene.sh" "$@"
