#!/usr/bin/env bash
# Read-only repository hygiene, package boundary, copyright, privacy, and db/*.tsv storage audit.
# Usage:
#   scripts/audit_repo_hygiene.sh [--staged] [--doctor]
set -euo pipefail

ROOT="$(git rev-parse --show-toplevel)"
cd "$ROOT"

STAGED=0
RUN_DOCTOR=0
while [[ $# -gt 0 ]]; do
    case "$1" in
        --staged) STAGED=1 ;;
        --doctor) RUN_DOCTOR=1 ;;
        -h|--help)
            echo "Usage: $0 [--staged] [--doctor]" >&2
            exit 2
            ;;
        *)
            echo "Unknown option: $1" >&2
            exit 2
            ;;
    esac
    shift
done

ERRORS=0
fail() { echo "  [FAIL] $*"; ERRORS=$((ERRORS + 1)); }
ok()   { echo "  [OK]   $*"; }

SCAN_TMP="$(mktemp -d "${TMPDIR:-/tmp}/aspf-hygiene.XXXXXX")"
trap 'rm -rf "$SCAN_TMP"' EXIT

echo "=== Apple Silicon Port Factory — Repo Hygiene Audit ==="

# 1. Zero git submodules / gitlinks & third_party untracked
echo "[1/10] Checking submodules, gitlinks, third_party, and legal notices..."
if [[ -f .gitmodules ]]; then
    fail ".gitmodules exists (repo must stay single-repo with zero submodules)"
else
    ok "No .gitmodules"
fi
GITLINKS="$(git ls-files --stage | awk '$1 == "160000" { print $4 }')"
if [[ -n "$GITLINKS" ]]; then
    fail "Gitlink submodule entries found: $GITLINKS"
else
    ok "Zero gitlink entries"
fi
TP_TRACKED="$(git ls-files third_party/)"
if [[ -n "$TP_TRACKED" ]]; then
    fail "third_party/ files must not be tracked: $(echo "$TP_TRACKED" | head -n 5)"
else
    ok "third_party/ stays untracked"
fi
for req in LICENSE-MIT LICENSE-APACHE LICENSE-LGPL-2.1 THIRD_PARTY_NOTICES.md; do
    if [[ ! -s "$req" ]]; then
        fail "Required license/notice file missing or empty: $req"
    fi
done
MD_ISSUES="$(python3 -B - <<'PY'
import os, re, subprocess
issues = []
for link_name in ("CLAUDE.md", "GEMINI.md"):
    if not os.path.islink(link_name) or os.readlink(link_name) != "AGENTS.md":
        issues.append(f"{link_name}: must be a symlink to AGENTS.md")
fence_re = re.compile(r"^\s*(\x60{3,}|~{3,})")
for f in subprocess.check_output(["git", "ls-files"], text=True).splitlines():
    if not f.endswith(".md") or os.path.islink(f) or not os.path.exists(f):
        continue
    in_fence = None
    start = 0
    with open(f, errors="replace") as fh:
        for lineno, line in enumerate(fh, 1):
            m = fence_re.match(line)
            if m:
                tok = m.group(1)
                if in_fence is None:
                    in_fence = (tok[0], len(tok))
                    start = lineno
                elif tok[0] == in_fence[0] and len(tok) >= in_fence[1] and line.strip() == tok:
                    in_fence = None
    if in_fence is not None:
        issues.append(f"{f}:{start}: unclosed fenced code block")
for iss in issues[:25]:
    print(iss)
PY
)"
if [[ -n "$MD_ISSUES" ]]; then
    fail "Markdown / instruction symlink issue(s) found:"
    echo "$MD_ISSUES" | sed 's/^/         /'
else
    ok "CLAUDE.md/GEMINI.md symlinks intact and tracked markdown fences balanced"
fi

# 2. db/*.tsv storage: catalogs are plain text (reviewable diffs, no Git LFS needed to build,
#    test or run doctor); only large analysis tables go to Git LFS.
echo "[2/10] Checking db/*.tsv storage (plain-text catalogs, Git LFS for large tables)..."
LFS_BAD=0
LFS_LIMIT=$((1024 * 1024))
PLAIN_CATALOGS=" db/ops_x86_to_arm64.tsv db/isa_coverage.tsv db/win32_apis.tsv db/shader_formats.tsv db/game_profiles.tsv db/stub_inventory.tsv "
while IFS= read -r f; do
    [[ -z "$f" ]] && continue
    ATTR="$(git check-attr filter -- "$f" | awk -F': ' '{print $NF}')"
    if [[ "$ATTR" == "lfs" ]]; then
        if [[ "$PLAIN_CATALOGS" == *" $f "* ]]; then
            fail "$f is in Git LFS; doctor-checked catalogs must stay plain text"
            LFS_BAD=1
        fi
        continue
    fi
    if [[ "$PLAIN_CATALOGS" == *" $f "* ]]; then
        continue
    fi
    SIZE="$(git cat-file -s ":$f" 2>/dev/null || echo 0)"
    if (( SIZE > LFS_LIMIT )); then
        fail "$f is $SIZE bytes of plain text; add tables over 1 MiB to Git LFS in .gitattributes"
        LFS_BAD=1
    fi
done < <(git ls-files 'db/*.tsv')
[[ $LFS_BAD -eq 0 ]] && ok "db catalogs are plain text; tables over 1 MiB are in Git LFS"

# Single-pass file scanner for [3/10], [5/10], [8/10], [9/10], and [10/10].
# Reads each file at most once, peeks 4 KiB to skip binary files (such as
# port-runner/prebuilt/*.a) before reading the remainder, and only invokes
# strip_line_comment / regex line scans when fast byte pre-filters match.
python3 -B - "$STAGED" "$SCAN_TMP" <<'PY'
import os, re, subprocess, sys
from collections import defaultdict

staged = sys.argv[1] == "1"
out_dir = sys.argv[2]

def read_text_bytes(fp):
    try:
        with open(fp, "rb") as fh:
            head = fh.read(4096)
            if b"\x00" in head:
                return None
            if len(head) < 4096:
                return head
            rest = fh.read()
            return head + rest if rest else head
    except OSError:
        return None

def strip_line_comment(line):
    in_s, esc = False, False
    for i, ch in enumerate(line):
        if in_s:
            if esc:
                esc = False
            elif ch == "\\":
                esc = True
            elif ch == '"':
                in_s = False
        elif ch == '"':
            in_s = True
        elif ch == "/" and i + 1 < len(line) and line[i + 1] == "/":
            return line[:i]
    return line

# [3/10] Blood package boundaries & banned platform footguns
boundary_fast_re = re.compile(
    rb"CGDisplaySetDisplayMode|FullScreenPrimary|THREAD_PRECEDENCE_POLICY|"
    rb"com\.apple\.quarantine|AlanWake2\.exe|0x1_?4"
)
aw2_va_re = re.compile(r"\b0x1_?4[0-3][0-9a-fA-F_]{6}\b")
boundary_hits = []

# [5/10] Personal paths & Steam64 IDs (tracked or staged text files, excluding db/)
path_cmd = ["git", "diff", "--cached", "--name-only", "--diff-filter=ACMR"] if staged else ["git", "ls-files"]
tracked_files = [f for f in subprocess.check_output(path_cmd, text=True).splitlines() if f]
path_skip_files = {".agents/mcp_config.json"}
path_targets = {f for f in tracked_files if f not in path_skip_files and not f.startswith("db/")}
path_fast_re = re.compile(rb"/Users/|/Volumes/|7656119")
user_re = re.compile(r"/Users/([A-Za-z0-9_-]+)")
vol_re = re.compile(r"/Volumes/([A-Za-z0-9_-]+)")
steam64_re = re.compile(r"\b(7656119\d{10})\b")
ok_users = {"name", "user", "username", "alice", "bob", "Shared"}
ok_vols = {"MySSD", "SSD", "External", "drive", "Volume", "Data"}
ok_steam64 = {"76561197960265728", "76561198000000000", "76561198000000001", "76561198000000002"}
path_hits_by_file = {}

# [8/10] win32-*/package.blood Metal/objc2 refs
metal_fast_re = re.compile(rb"port_metal4|Metal|objc2")
banned_metal_re = re.compile(r"(?:port_metal4|MetalFX|Metal|objc2)")
metal_hits = []

# [9/10] win32-* top-byte handle tags
INTENTIONAL_ALIASES = {
    ("blood/packages/win32-window/native/window_appkit.m", "ASPF_WIN_TAG_WINDOW", 0x57),
}
const_re = re.compile(r"^\s*(?:pub\s+|priv\s+)?const\s+([A-Z0-9_]+)\s*:\s*(u8|u64)\s*=\s*(.+?)\s*$")
define_re = re.compile(r"^\s*#\s*define\s+([A-Z0-9_]+)\s+(.+?)\s*$")
hex_re = re.compile(r"^0[xX]([0-9a-fA-F_]+)(?:u64|u8|ULL|UL|U)?$")
shift_re = re.compile(r"^\(?\s*(0[xX][0-9a-fA-F_]+|[0-9]+|'(.)')(?:u64|ULL|UL|U)?\s*<<\s*(5[6-9]|6[0-3])\s*\)?$")

def parse_top_byte(expr):
    e = expr.strip()
    while e.startswith("(") and e.endswith(")"):
        e = e[1:-1].strip()
    m = hex_re.match(e)
    if m:
        raw_hex = m.group(1).replace("_", "")
        if len(raw_hex) == 16:
            val = int(raw_hex, 16)
            top = (val >> 56) & 0xFF
            if (val & 0x00FF_FFFF_FFFF_FFFF) == 0:
                return top, None
            if (val & 0x0000_0000_FFFF_FFFF) == 0:
                return top, (val >> 32) & 0xFFFF_FFFF
        return None, None
    m = shift_re.match(e)
    if m:
        base = ord(m.group(2)) if m.group(2) is not None else int(m.group(1).replace("_", ""), 0)
        sh = int(m.group(3))
        top = ((base << sh) >> 56) & 0xFF
        return top, None
    return None, None

seen_top = defaultdict(list)
seen_sub32 = defaultdict(list)
tag_bytes = {}
tag_u64s = {}

# [10/10] LGPL-2.1-or-later / Wine attribution policy
ALLOWLIST = {
    "blood/packages/port-manifest/api_sets.blood",
    "blood/packages/port-manifest/api_sets_data.blood",
    "blood/packages/port-manifest/crt_forwards.blood",
    "blood/packages/port-manifest/crt_forwards_data.blood",
    "blood/packages/port-manifest/d3dx_forwards.blood",
    "blood/packages/port-manifest/d3dx_forwards_data.blood",
}
LICENSE_FILENAME_PKGS = {"port-factory", "factory-bundle"}
FFMPEG_OPT_BRIDGE_FILE = "blood/packages/port-runner/native/ffmpeg_opt_bridge.c"
lgpl_fast_re = re.compile(rb"gpl|wine|codeweavers|julliard", re.IGNORECASE)
gpl_spdx_fast_re = re.compile(rb"SPDX-License-Identifier\s*:\s*GPL-", re.IGNORECASE)
gpl_spdx_re = re.compile(r"SPDX-License-Identifier\s*:\s*GPL-", re.IGNORECASE)
spdx_lgpl_re = re.compile(r"^\s*//+\s*SPDX-License-Identifier:\s*LGPL-2\.1-or-later\s*$")
origin_re = re.compile(
    r"(?:\bCopyright\b|\bDerived\s+from\b|\bPorted\s+from\b|\bUpstream:)",
    re.IGNORECASE,
)
marker_re = re.compile(
    r"\bLGPL|\bWine\s+project\s+authors\b|\bCodeWeavers\b|\bJulliard\b",
    re.IGNORECASE,
)
lgpl_disclaimer_re = re.compile(
    r"(?:\b(?:no|not|zero|without|never)\s+(?:[A-Za-z0-9._-]+\s*/\s*)*|\bnon-)$",
    re.IGNORECASE,
)
lgpl_hits = []
win32_lgpl_count = 0

def scan_paths(rel, data, lines=None):
    if not path_fast_re.search(data):
        return
    if lines is None:
        lines = data.decode("utf-8", errors="ignore").splitlines()
    fhits = []
    for idx, line in enumerate(lines, 1):
        if "/Users/" in line:
            for m in user_re.finditer(line):
                if m.group(1) not in ok_users:
                    fhits.append(f"{rel}:{idx}: {m.group(0)}")
        if "/Volumes/" in line:
            for m in vol_re.finditer(line):
                if m.group(1) not in ok_vols:
                    fhits.append(f"{rel}:{idx}: {m.group(0)}")
        if "7656119" in line:
            for m in steam64_re.finditer(line):
                if m.group(1) not in ok_steam64:
                    fhits.append(f"{rel}:{idx}: personal Steam64 ID {m.group(1)}")
    if fhits:
        path_hits_by_file[rel] = fhits

scanned_path_files = set()
if os.path.isdir("blood/packages"):
    for root, dirs, files in os.walk("blood/packages"):
        dirs[:] = sorted(d for d in dirs if d != ".blood")
        for fn in sorted(files):
            fp = os.path.join(root, fn)
            rel = fp.replace("\\", "/")
            data = read_text_bytes(fp)
            if rel in path_targets:
                scanned_path_files.add(rel)
            if data is None:
                continue

            parts = rel.split("/")
            pkg = parts[2] if len(parts) >= 4 else ""
            in_win32 = pkg.startswith("win32-")
            is_test = rel.endswith("_tests.blood") or "/tests/" in rel
            is_src = fn.endswith((".blood", ".c", ".h", ".m", ".S"))
            is_tag_src = in_win32 and not is_test and fn.endswith((".blood", ".c", ".h", ".m"))
            is_win32_manifest = in_win32 and len(parts) == 4 and fn == "package.blood"

            want_boundary = is_src and not is_test and len(boundary_hits) < 20 and bool(boundary_fast_re.search(data))
            want_path = rel in path_targets and bool(path_fast_re.search(data))
            want_metal = is_win32_manifest and len(metal_hits) < 30 and bool(metal_fast_re.search(data))
            want_tags = is_tag_src and b"TAG" in data
            want_lgpl = bool(lgpl_fast_re.search(data))

            if not (want_boundary or want_path or want_metal or want_tags or want_lgpl):
                continue

            lines = data.decode("utf-8", errors="ignore").splitlines()

            if want_boundary:
                is_audio = pkg.startswith("win32-audio") or fn.startswith("avrt")
                for idx, line in enumerate(lines, 1):
                    if not (
                        "CGDisplaySetDisplayMode" in line
                        or "FullScreenPrimary" in line
                        or (is_audio and "THREAD_PRECEDENCE_POLICY" in line)
                        or "com.apple.quarantine" in line
                        or "AlanWake2.exe" in line
                        or "0x14" in line
                        or "0x1_4" in line
                    ):
                        continue
                    code = strip_line_comment(line) if "//" in line else line
                    if not code.strip():
                        continue
                    if "CGDisplaySetDisplayMode" in code or "FullScreenPrimary" in code:
                        boundary_hits.append(f"{rel}:{idx}: banned display/fullscreen API: {line.strip()}")
                    if is_audio and "THREAD_PRECEDENCE_POLICY" in code:
                        boundary_hits.append(f"{rel}:{idx}: banned THREAD_PRECEDENCE_POLICY in audio/avrt: {line.strip()}")
                    if "com.apple.quarantine" in code:
                        boundary_hits.append(f"{rel}:{idx}: banned quarantine xattr reference: {line.strip()}")
                    if "AlanWake2.exe" in code and rel != "blood/packages/factory-catalogs/game_profiles.blood":
                        boundary_hits.append(f"{rel}:{idx}: hardcoded AlanWake2.exe in universal Blood package: {line.strip()}")
                    if "0x14" in code or "0x1_4" in code:
                        for m in aw2_va_re.finditer(code):
                            val = int(m.group(0).replace("_", ""), 16)
                            if val not in (0x14292967, 0x14000000):
                                boundary_hits.append(f"{rel}:{idx}: hardcoded AW2 guest VA literal {m.group(0)} in universal Blood package")

            if want_path:
                scan_paths(rel, data, lines)

            if want_metal:
                for idx, line in enumerate(lines, 1):
                    if not ("port_metal4" in line or "Metal" in line or "objc2" in line):
                        continue
                    code = strip_line_comment(line) if "//" in line else line
                    if banned_metal_re.search(code):
                        metal_hits.append(f"{rel}:{idx}: {line.strip()}")

            if want_tags:
                for idx, line in enumerate(lines, 1):
                    if "TAG" not in line:
                        continue
                    code = strip_line_comment(line) if "//" in line else line
                    mc = const_re.match(code)
                    if mc:
                        name, ty, expr = mc.group(1), mc.group(2), mc.group(3)
                        if ty == "u8" and name.endswith("_TAG_BYTE"):
                            mh = hex_re.match(expr.strip())
                            if mh:
                                tag_bytes[(rel, name)] = (idx, int(mh.group(1).replace("_", ""), 16))
                            continue
                        if ty != "u64" or not name.endswith("_TAG"):
                            continue
                        top, sub32 = parse_top_byte(expr)
                    else:
                        md = define_re.match(code)
                        if not md:
                            continue
                        name, expr = md.group(1), md.group(2)
                        if "TAG" not in name or any(s in name for s in ("MASK", "SHIFT", "BITS", "SIZE")):
                            continue
                        top, sub32 = parse_top_byte(expr)
                    if top is None or top in (0x00, 0xFF):
                        continue
                    if (rel, name, top) in INTENTIONAL_ALIASES:
                        continue
                    tag_u64s[(rel, name)] = (idx, top)
                    if sub32 is not None:
                        seen_sub32[(pkg, sub32)].append((rel, idx, name))
                    seen_top[top].append((pkg, rel, idx, name, sub32))

            if want_lgpl:
                if gpl_spdx_fast_re.search(data):
                    for idx, line in enumerate(lines, 1):
                        if gpl_spdx_re.search(line):
                            lgpl_hits.append(f"{rel}:{idx}: forbidden GPL SPDX header: {line.strip()}")
                if rel in ALLOWLIST:
                    continue
                allow_lic_literal = pkg in LICENSE_FILENAME_PKGS
                file_markers = []
                for idx, line in enumerate(lines, 1):
                    scan_line = line
                    if allow_lic_literal:
                        scan_line = scan_line.replace('"licenses/LICENSE-LGPL-2.1"', '""').replace('"LICENSE-LGPL-2.1"', '""')
                    if rel == FFMPEG_OPT_BRIDGE_FILE:
                        scan_line = scan_line.replace('"LGPL version 2.1 or later"', '""')
                    is_comment = scan_line.lstrip().startswith(("//", "/*", "*", "#"))
                    for m in marker_re.finditer(scan_line):
                        tok = m.group(0).lower()
                        if is_comment and tok.startswith("lgpl") and lgpl_disclaimer_re.search(scan_line[:m.start()]):
                            continue
                        file_markers.append((idx, line.strip()))
                        break
                    if in_win32 and file_markers:
                        break
                if not file_markers:
                    continue
                if in_win32:
                    head = lines[:20]
                    has_spdx = any(spdx_lgpl_re.match(l) for l in head)
                    has_origin = any(
                        l.lstrip().startswith(("//", "/*", "*")) and origin_re.search(l)
                        for l in head
                    )
                    if has_spdx and has_origin:
                        win32_lgpl_count += 1
                    else:
                        missing = []
                        if not has_spdx:
                            missing.append("// SPDX-License-Identifier: LGPL-2.1-or-later")
                        if not has_origin:
                            missing.append("upstream copyright/origin comment")
                        first_idx, first_line = file_markers[0]
                        lgpl_hits.append(
                            f"{rel}:{first_idx}: missing {', '.join(missing)} in first 20 lines: {first_line}"
                        )
                else:
                    for idx, text in file_markers:
                        lgpl_hits.append(f"{rel}:{idx}: {text}")

# Scan other tracked/staged paths and the remaining text files for [5/10].
for rel in sorted(path_targets - scanned_path_files):
    data = read_text_bytes(rel)
    if data is not None:
        scan_paths(rel, data)

# Preserve git ls-files / git diff ordering for [5/10].
path_hits = []
for rel in tracked_files:
    fhits = path_hits_by_file.get(rel)
    if fhits:
        path_hits.extend(fhits)
        if len(path_hits) >= 30:
            break

tag_hits = []
for top in sorted(seen_top):
    entries = sorted(seen_top[top], key=lambda e: (e[1], e[2]))
    pkgs = {e[0] for e in entries}
    if len(entries) > 1 and not (len(pkgs) == 1 and all(e[4] is not None for e in entries)):
        ch = chr(top) if 32 <= top < 127 else "?"
        locs = ", ".join(f"{e[1]}:{e[2]} ({e[3]})" for e in entries)
        tag_hits.append(f"duplicate top-byte tag 0x{top:02X} ('{ch}'): {locs}")

for (pkg, sub32), entries in sorted(seen_sub32.items()):
    if len(entries) > 1:
        entries = sorted(entries)
        locs = ", ".join(f"{e[0]}:{e[1]} ({e[2]})" for e in entries)
        tag_hits.append(f"duplicate 32-bit tag 0x{sub32:08X} in {pkg}: {locs}")

for (rel, bname), (bidx, bval) in sorted(tag_bytes.items()):
    stem = bname[:-len("_TAG_BYTE")]
    for cand in (f"{stem}_HANDLE_TAG", f"{stem}_TAG"):
        if (rel, cand) in tag_u64s:
            tidx, tval = tag_u64s[(rel, cand)]
            if bval != tval:
                tag_hits.append(f"{rel}:{bidx}: {bname}=0x{bval:02X} disagrees with {cand} top byte 0x{tval:02X} (line {tidx})")

def write_lines(name, items):
    with open(os.path.join(out_dir, name), "w", encoding="utf-8") as fh:
        if items:
            fh.write("\n".join(items) + "\n")

write_lines("boundary.txt", boundary_hits[:20])
write_lines("paths.txt", path_hits[:30])
write_lines("metal.txt", sorted(metal_hits)[:30])
write_lines("tags.txt", tag_hits[:30])
write_lines("lgpl.txt", [str(win32_lgpl_count)] + lgpl_hits[:30])
PY

# 3. Hard package/crate boundaries & banned platform footguns
echo "[3/10] Checking architectural boundaries & banned platform footguns..."
if [[ -d blood/packages ]]; then
    BLOOD_BOUNDARY_HITS="$(cat "$SCAN_TMP/boundary.txt")"
    if [[ -n "$BLOOD_BOUNDARY_HITS" ]]; then
        fail "Blood package boundary or banned-API violation(s):"
        echo "$BLOOD_BOUNDARY_HITS" | sed 's/^/         /'
    else
        ok "Blood package boundaries and platform invariants clean"
    fi
fi

if [[ -e crates ]]; then
    fail "Legacy crates/ directory must not exist (archived on legacy-rust)"
fi
RUST_FILES="$(git ls-files | grep -E '(^|/)([^/]+\.rs|Cargo\.toml|Cargo\.lock)$|^\.cargo/' || true)"
if [[ -n "$RUST_FILES" ]]; then
    fail "Tracked .rs, Cargo.toml, Cargo.lock, or .cargo/ file(s) found:"
    echo "$RUST_FILES" | sed 's/^/         /' | head -n 25
else
    ok "Zero tracked crates/, .rs, Cargo.toml, or Cargo.lock files"
fi

# 4. Copyrighted game binaries, assets, bundles & captures
echo "[4/10] Checking for tracked game binaries, assets, bundles, or captures..."
if [[ $STAGED -eq 1 ]]; then
    FILE_LIST_CMD=(git diff --cached --name-only --diff-filter=ACMR)
else
    FILE_LIST_CMD=(git ls-files)
fi
BAD_FILES="$("${FILE_LIST_CMD[@]}" | grep -iE '\.(exe|dll|rmdblob|rmdtoc|binrfx|bnk|wem|bk2|pak|ucas|utoc|ipa|mobileprovision|png|jpg|jpeg|webp|mp4|mov)$|\.app/|steam_library_browser\.html$' || true)"
if [[ -n "$BAD_FILES" ]]; then
    fail "Tracked binary/asset/bundle/image files found:"
    echo "$BAD_FILES" | sed 's/^/         /' | head -n 25
else
    ok "Zero copyrighted binaries, assets, bundles, or screenshots tracked"
fi

# 5. Hardcoded personal paths & Steam64 IDs (excluding doc placeholders, /Users/Shared, and .agents/mcp_config.json)
echo "[5/10] Scanning tracked text files for hardcoded personal paths & Steam64 IDs..."
PATH_HITS="$(cat "$SCAN_TMP/paths.txt")"
if [[ -n "$PATH_HITS" ]]; then
    fail "Hardcoded personal paths or Steam64 IDs found:"
    echo "$PATH_HITS" | sed 's/^/         /'
else
    ok "Zero hardcoded personal /Users/, /Volumes/, or Steam64 IDs"
fi

# 6. Reviewed failing and stub providers (a row is a route, not a source macro)
echo "[6/10] Checking zero-new-stub policy against db/stub_inventory.tsv..."
if [[ -f db/stub_inventory.tsv ]]; then
    STUB_SCHEMA_OUT="$(python3 -B - <<'PY'
with open("db/stub_inventory.tsv", encoding="utf-8") as fh:
    lines = fh.read().splitlines()
if not lines or lines[0] != "dll\tapi\tkind\tfile\tline\tdetail":
    got = lines[0] if lines else "<empty>"
    print(f"ERR:unexpected header in db/stub_inventory.tsv: {got!r}")
    raise SystemExit(0)
count = 0
for idx, line in enumerate(lines[1:], 2):
    if not line:
        print(f"ERR:blank line at db/stub_inventory.tsv:{idx}")
        raise SystemExit(0)
    cols = line.split("\t")
    if len(cols) != 6:
        print(f"ERR:db/stub_inventory.tsv:{idx}: expected 6 columns, got {len(cols)}")
        raise SystemExit(0)
    dll, api, kind, src_file, line_no, _detail = cols
    if not dll or not api or not kind or not src_file or not line_no.isdigit():
        print(f"ERR:db/stub_inventory.tsv:{idx}: malformed row: {line!r}")
        raise SystemExit(0)
    count += 1
print(f"OK:{count}")
PY
)"
    if [[ "$STUB_SCHEMA_OUT" == ERR:* ]]; then
        fail "${STUB_SCHEMA_OUT#ERR:}"
    else
        ok "db/stub_inventory.tsv schema valid (${STUB_SCHEMA_OUT#OK:} export row(s))"
    fi
else
    fail "db/stub_inventory.tsv is missing (run tools/opsdb.sh stub-sync / port-factory stub-sync)"
fi

# 7. Optional catalog drift check
if [[ $RUN_DOCTOR -eq 1 ]]; then
    echo "[7/10] Running tools/opsdb.sh doctor --repo . ..."
    if python3 -B "$ROOT/tools/win32_catalog.py" check && "$ROOT/tools/opsdb.sh" doctor --repo .; then
        ok "All canonical db/*.tsv catalogs are in sync"
    else
        fail "port-factory doctor reported drift (run tools/opsdb.sh doctor --fix --repo .)"
    fi
else
    echo "[7/10] Skipping port-factory doctor (pass --doctor to include)"
fi

# 8. Blood win32-* package manifests must remain free of direct Metal/objc2 references
echo "[8/10] Checking blood/packages/win32-*/package.blood for direct Metal/objc2 references..."
WIN32_METAL_HITS="$(cat "$SCAN_TMP/metal.txt")"
if [[ -n "$WIN32_METAL_HITS" ]]; then
    fail "Direct port_metal4/Metal/MetalFX/objc2 reference(s) in win32-*/package.blood:"
    echo "$WIN32_METAL_HITS" | sed 's/^/         /'
else
    ok "Zero non-comment port_metal4/Metal/MetalFX/objc2 lines in blood/packages/win32-*/package.blood"
fi

# 9. Blood win32-* top-byte handle tags must be unique across all win32-* packages
echo "[9/10] Checking blood/packages/win32-*/ for duplicate top-byte handle tags..."
HANDLE_TAG_HITS="$(cat "$SCAN_TMP/tags.txt")"
if [[ -n "$HANDLE_TAG_HITS" ]]; then
    fail "Duplicate or inconsistent win32-* handle tag(s):"
    echo "$HANDLE_TAG_HITS" | sed 's/^/         /'
else
    ok "Zero duplicate top-byte handle tags across blood/packages/win32-*/"
fi

# 10. Blood packages must enforce the LGPL-2.1-or-later / Wine attribution policy:
# - Reject `SPDX-License-Identifier: GPL-` everywhere under blood/packages/.
# - Outside blood/packages/win32-*/: strict deny except the 6 port-manifest files,
#   negated clean-room disclaimer comments, and the exact filename literals
#   `"licenses/LICENSE-LGPL-2.1"` / `"LICENSE-LGPL-2.1"` in port-factory/ and factory-bundle/.
# - Inside blood/packages/win32-*/: allow LGPL/Wine attribution markers only when the
#   first 20 lines include both `// SPDX-License-Identifier: LGPL-2.1-or-later` and an
#   explicit upstream copyright/origin comment (`Copyright`, `Derived from`, `Ported from`,
#   or `Upstream:`).
echo "[10/10] Checking blood/packages/ for unexpected LGPL/Wine attribution headers..."
if [[ ! -d blood/packages ]]; then
    fail "blood/packages directory is missing"
else
    WIN32_LGPL_COUNT="$(head -n 1 "$SCAN_TMP/lgpl.txt")"
    BLOOD_LGPL_HITS="$(tail -n +2 "$SCAN_TMP/lgpl.txt")"
    if [[ -n "$BLOOD_LGPL_HITS" ]]; then
        fail "Unexpected LGPL/Wine attribution header(s) in blood/packages/:"
        echo "$BLOOD_LGPL_HITS" | sed 's/^/         /'
    else
        ok "Zero unexpected LGPL/Wine attribution headers in blood/packages/ (6 port-manifest files allowlisted; ${WIN32_LGPL_COUNT} LGPL-2.1-or-later file(s) in win32-*/)"
    fi
fi

echo
if [[ $ERRORS -gt 0 ]]; then
    echo "FAILED: $ERRORS issue(s) detected."
    exit 1
fi
echo "PASSED: Repo hygiene audit clean."
