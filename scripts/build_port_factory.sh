#!/usr/bin/env bash
# Single local release profile. CI/SDK may supply an explicit isolated store.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
if [[ $# -gt 0 && "$1" != --if-needed ]] || [[ $# -gt 1 ]]; then
    echo 'usage: scripts/build_port_factory.sh [--if-needed]' >&2
    exit 2
fi
if [[ -n "${PORT_FACTORY_DB:-}" ]]; then
    db="$PORT_FACTORY_DB"
else
    args=(path opt-s --repo "$ROOT" --mkdir)
    if [[ -n "${ASPF_DB_SLOT:-}" ]]; then args+=(--slot "$ASPF_DB_SLOT"); fi
    db="$("$ROOT/scripts/blood_db.sh" "${args[@]}")"
fi
bin="${PORT_FACTORY_BIN_OUT:-$ROOT/out/port-factory}"
[[ "$db" == /* ]] || db="$PWD/$db"
[[ "$bin" == /* ]] || bin="$PWD/$bin"
mkdir -p "$(dirname "$db")" "$(dirname "$bin")"
parent="$(cd "$(dirname "$db")" && pwd -P)"
db="$parent/$(basename "$db")"
if [[ "$db" == "$ROOT/blood/.blood" || "$db" == "$ROOT/.blood" || -L "$db" ]]; then
    echo "error: choose an isolated PORT_FACTORY_DB outside the workspace store" >&2
    exit 2
fi
# Cache a receipt with the executable, so switching branches or editing Blood
# sources cannot silently run yesterday's catalog checks on the new schema.
stamp="$bin.inputs"
fingerprint() {
    python3 -B - "$ROOT" "${BLOOD:-blood}" <<'PY'
import hashlib, os, pathlib, shutil, subprocess, sys
root = pathlib.Path(sys.argv[1])
compiler = pathlib.Path(shutil.which(sys.argv[2]) or sys.argv[2]).resolve()
h = hashlib.sha256(subprocess.check_output([str(compiler), "--version"]))
for name in ("SDKROOT", "DEVELOPER_DIR", "MACOSX_DEPLOYMENT_TARGET"):
    h.update(f"{name}={os.environ.get(name, '')}\n".encode())
# Include native bridges and headers. Ignore staged runner archives and stores.
sources = [root / "blood/workspace.blood", root / "scripts/build_port_factory.sh", compiler]
sources.extend((root / "blood/packages").glob("*/*.blood"))
sources.extend((root / "blood/packages").glob("*/native/**/*"))
sources.extend((root / "blood/native").rglob("*"))
for p in sorted(sources):
    st = p.stat()
    h.update(f"{p}:{st.st_size}:{st.st_mtime_ns}:{st.st_ctime_ns}\n".encode())
print(h.hexdigest())
PY
}
sig="$(fingerprint)"
if [[ "${1:-}" = --if-needed && -x "$bin" && -f "$stamp" && "$(cat "$stamp")" = "$sig" ]]; then
    exit 0
fi
tmp="$(mktemp "$(dirname "$bin")/.port-factory.XXXXXXXX")"
trap 'rm -f "$tmp" "$tmp.inputs"' EXIT
echo "[factory] building port_factory.main --release --opt s" >&2
(cd "$ROOT/blood" && BLOOD_DB="$db" "${BLOOD:-blood}" --db "$db" build port_factory.main --release --opt s -o "$tmp" >&2)
chmod 755 "$tmp"
printf '%s\n' "$sig" > "$tmp.inputs"
mv -f "$tmp" "$bin"
mv -f "$tmp.inputs" "$stamp"
echo "[factory] built $bin" >&2
