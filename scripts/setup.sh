#!/usr/bin/env zsh
# One-time / idempotent bootstrap for the Apple Silicon Port Factory workspace.
set -uo pipefail
cd "${0:A:h}/.."

ok()   { print -P "%F{green}✓%f $*"; }
warn() { print -P "%F{yellow}!%f $*"; }
fail() { print -P "%F{red}✗%f $*"; }

# 1. Blood 0.0.26 toolchain (https://github.com/anomalyco/blood)
BLOOD="${BLOOD:-blood}"
EXPECTED_BLOOD="0.0.26"
if command -v "$BLOOD" >/dev/null 2>&1; then
  BLOOD_VER="$("$BLOOD" --version 2>/dev/null | head -n 1)"
  if [[ "$(printf '%s' "$BLOOD_VER" | awk '{print $2}')" == "$EXPECTED_BLOOD" ]]; then
    ok "Blood toolchain: $BLOOD_VER"
  else
    warn "Blood toolchain version mismatch: found '$BLOOD_VER' (expected $EXPECTED_BLOOD)"
  fi
else
  fail "blood not found (install v$EXPECTED_BLOOD from https://github.com/anomalyco/blood/releases/tag/v$EXPECTED_BLOOD)"
fi

# 2. Canonical db/ catalogs (plain text; Git LFS is not required for Blood builds/tests)
if [[ -s db/win32_apis.tsv && -s db/ops_x86_to_arm64.tsv && -s db/wine12_exports.tsv ]]; then
  ok "Canonical plain-text db/*.tsv catalogs present"
else
  fail "Missing canonical db/*.tsv catalog(s) under db/"
fi

# 3. Optional third_party references (no git submodules; fetched via plain git clone)
if [[ -f third_party/vgmstream/src/coding/libs/vorbis_codebooks_wwise.h ]]; then
  ok "third_party/vgmstream (optional Wwise Vorbis codebooks)"
else
  warn "third_party/vgmstream not fetched (optional; run ./scripts/third_party.sh for Wwise Vorbis decoding)"
fi

# 4. Native shader toolchain and optional reference compiler
if xcrun metal --version >/dev/null 2>&1 && xcrun metallib --version >/dev/null 2>&1; then
  ok "Xcode Metal toolchain"
else
  fail "Install the Metal Toolchain in Xcode Components"
fi
MSC=""
for c in "${METAL_IRCONVERTER_DYLIB:-}" "$HOME/.local/opt/metal-shaderconverter/lib/libmetalirconverter.dylib" \
         /opt/homebrew/lib/libmetalirconverter.dylib \
         /usr/local/lib/libmetalirconverter.dylib \
         /opt/metal-shaderconverter/lib/libmetalirconverter.dylib; do
  [[ -n "$c" && -f "$c" ]] && { MSC="$c"; break; }
done
if [[ -n "$MSC" ]]; then
  ok "Metal Shader Converter: $MSC"
else
  ok "Using the native shader converter (Apple MSC is optional for reference tests)"
fi

# 5. Optional user-supplied game install check
GAME_DIR="${PORT_GAME_DIR:-${AW2_GAME_DIR:-}}"
if [[ -n "$GAME_DIR" && -d "$GAME_DIR" ]]; then
  ok "Configured game directory: $GAME_DIR"
else
  warn "No PORT_GAME_DIR / AW2_GAME_DIR set (supply your own legally owned Windows game via --game-dir or PORT_GAME_DIR)"
fi

# 6. Companion developer tools (Python, Swift, optional Zig for guest corpus)
command -v python3 >/dev/null 2>&1 \
  && ok "python3 $(python3 -c 'import sys;print(sys.version.split()[0])')" \
  || fail "python3 not found"
command -v swift >/dev/null 2>&1 \
  && ok "swift $(swift --version 2>/dev/null | head -n 1)" \
  || warn "swift not found (needed for macos/ASPF and CryptoKit staticlib)"
if command -v zig >/dev/null 2>&1; then
  ok "zig $(zig version)"
else
  warn "zig missing (optional, needed to compile tools/blood_guest_corpus.py C guests)"
fi

# 7. Build port-factory using an isolated BLOOD_DB (~3.9 GiB RSS on Blood 0.0.26).
#    Full port-runner (`scripts/build_port_runner.sh --release --db <dir> -o out/port-runner`)
#    requires ~46.8 GiB RSS and is left as an explicit step. Never share a BLOOD_DB across
#    worktrees or reuse a store for `blood test` after `blood lint`.
if command -v "$BLOOD" >/dev/null 2>&1; then
  SETUP_DB="$(mktemp -d "${TMPDIR:-/tmp}/aspf-setup-pf-db.XXXXXX")"
  trap 'rm -rf "$SETUP_DB"' EXIT
  mkdir -p out
  if (cd blood && BLOOD_DB="$SETUP_DB" "$BLOOD" --db "$SETUP_DB" build port_factory.main --release --opt s -o ../out/port-factory >/dev/null 2>&1); then
    ok "Built out/port-factory (isolated BLOOD_DB)"
  else
    fail "Failed to build port_factory.main (run from blood/ with an isolated --db to inspect)"
  fi
  warn "To build the full runtime runner (~46.8 GiB RSS): scripts/build_port_runner.sh --release --db /tmp/aspf-runner-db -o out/port-runner"
fi
