#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Demand-driven PE32+ Win32 shard closure planner and exact-shard generator.

Walks a Windows x86-64 game directory's PE32+ import tables (DataDirectory[1])
and delay-load import tables (DataDirectory[13]) — skipping symlinks and
non-x86-64 (e.g. 32-bit 0x14c) PEs — resolves DLLs and symbols against the
repository's declarative manifests, routing tables, API-set mappings, forward
tables, export catalogs, and `blood/packages/win32-*/` export registrations,
and maps required `(dll, export)` pairs through `blood/data/win32_shards.json`.

Emits `required_shards.json` compatible with both:
  - `scripts/build_port_runner.sh --shards-spec required_shards.json`
  - `scripts/build_ios_staticlibs.sh --shards-spec required_shards.json`

With `--emit-exact-dir <dir>` (Option 2 bespoke shards), packs only the
required sharded leaf packages (`<= 12` leaves per shard by default) into
`1..M` `win32-shard-<slot>/` packages reusing existing shard slot prefixes
(`wkernel`, `wntdll`, ...) with remaining slots stubbed and zero `port-runner`
source edits.
"""

from __future__ import annotations

import argparse
import importlib.util
import json
import os
import re
import struct
import sys
import tomllib
from collections import defaultdict
from pathlib import Path
from typing import Any

IMAGE_FILE_MACHINE_AMD64 = 0x8664
IMAGE_NT_OPTIONAL_HDR64_MAGIC = 0x20B
IMAGE_FILE_DLL = 0x2000
IMAGE_DIR_EXPORT = 0
IMAGE_DIR_IMPORT = 1
IMAGE_DIR_DELAY_IMPORT = 13

FORWARDER_LIMIT = 8
DEFAULT_MAX_LEAVES_PER_SHARD = 12
DLL_EXTS = (".dll", ".drv", ".cpl", ".acm", ".ax", ".ocx", ".tlb")
PE_SCAN_EXTS = (".exe", ".dll", ".ocx", ".cpl", ".acm", ".ax", ".drv")

# Mirrors `scripts/build_ios_staticlibs.sh` framework/library exclusions and order.
MACOS_ONLY_FRAMEWORKS = {"AppKit", "Carbon", "IOKit"}
MACOS_ONLY_LIBS = {"pcap"}
SHARD_LIBS = {
    "wave4", "wave5a", "wave5b", "wave5c",
    "wkernel", "wntdll", "wuser32", "wwin32u", "wgdid2d", "wshell", "wole",
    "wcombase", "wwinstor", "wmf", "wcodecs", "waudio", "wgfx", "wnet",
    "wnetras", "wdotnet", "wdata", "wdiag", "wsysadmin",
    "aspf_cryptokit",
}
PREFERRED_FW_ORDER = [
    "Network", "Metal", "MetalFX", "QuartzCore", "CoreGraphics", "UIKit",
    "Foundation", "CoreFoundation", "AudioToolbox", "CoreAudio", "AVFoundation",
    "AVFAudio", "VideoToolbox", "CoreVideo", "CoreMedia", "GameController",
    "CoreHaptics", "Security", "CryptoKit", "Accelerate",
]
PREFERRED_LIB_ORDER = ["z", "resolv"]

SKIP_WIN32_PKGS = {"win32-abi-core", "win32-rt-base"}

AUXILIARY_EXE_PREFIXES = ("unins", "crash", "vc_redist", "vcredist")
AUXILIARY_EXE_EXACT = {"dxsetup.exe", "ue4prereqsetup_x64.exe", "ueprereqsetup_x64.exe"}

# ---------------------------------------------------------------------------
# String & DLL normalization (mirrors `pe_image.normalize_dll_name`)
# ---------------------------------------------------------------------------


def normalize_dll_name(name: str) -> str:
    s = name.replace("\\", "/").rsplit("/", 1)[-1].lower()
    if "." not in s:
        return s + ".dll"
    if s.endswith("."):
        return s[:-1]
    return s


def is_dll_literal(s: str) -> bool:
    low = s.lower()
    if not low or "/" in low or "\\" in low or " " in low or "*" in low:
        return False
    return low.endswith(DLL_EXTS)


def extract_blood_raw_const(text: str, const_name: str) -> str:
    pat = re.compile(rf'\bconst\s+{re.escape(const_name)}\s*:\s*str\s*=\s*r#"(.*?)"#', re.S)
    m = pat.search(text)
    return m.group(1) if m else ""


def strip_blood_line_comments(src: str) -> str:
    out: list[str] = []
    for line in src.splitlines():
        in_s = False
        esc = False
        cut = len(line)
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
                cut = i
                break
        out.append(line[:cut])
    return "\n".join(out)


# ---------------------------------------------------------------------------
# `port-manifest` table loader (reads directly from repo so tables never drift)
# ---------------------------------------------------------------------------


class Canonicalizer:
    def __init__(self, repo_root: Path) -> None:
        self.api_set_prefix: dict[str, str] = {}
        self.exact_aliases: dict[str, str] = {}
        self.default_builtin_overrides: list[str] = []
        self.middleware_families: dict[str, dict[str, list[str]]] = defaultdict(dict)
        self.msvcrt_compat: set[str] = set()
        self.crt_shared: dict[str, int] = {}
        self.d3dx_tables: dict[str, dict[str, int]] = {"d3dx9": {}, "d3dx10": {}, "d3dx11": {}}

        pm = repo_root / "blood" / "packages" / "port-manifest"
        self._load_api_sets(pm / "api_sets_data.blood")
        self._load_dll_map(pm / "dll_map.blood")
        self._load_middleware(pm / "middleware_data.blood")
        self._load_crt_forwards(pm / "crt_forwards_data.blood")
        self._load_d3dx_forwards(pm / "d3dx_forwards_data.blood")

    def _load_api_sets(self, path: Path) -> None:
        if not path.is_file():
            return
        body = extract_blood_raw_const(path.read_text(encoding="utf-8", errors="ignore"), "APISET_TSV")
        for line in body.splitlines():
            if "\t" not in line:
                continue
            contract, host = line.split("\t", 1)
            if not host or "-" not in contract:
                continue
            prefix = contract.rsplit("-", 1)[0].lower()
            self.api_set_prefix[prefix] = host.lower()

    def _load_dll_map(self, path: Path) -> None:
        if not path.is_file():
            return
        clean = strip_blood_line_comments(path.read_text(encoding="utf-8", errors="ignore"))
        m_ov = re.search(
            r"const\s+DEFAULT_BUILTIN_OVERRIDES\s*:\s*\[str\s*;\s*\d+\]\s*=\s*\[(.*?)\]",
            clean,
            re.S,
        )
        if m_ov:
            self.default_builtin_overrides = [
                normalize_dll_name(s) for s in re.findall(r'"([^"]+)"', m_ov.group(1))
            ]
        # Extract `match n { "a.dll" | "b.dll" => "c.dll" }` inside `canonical_dll`.
        m_fn = re.search(r"pub fn canonical_dll\([^)]*\)\s*->\s*str\s*\{(.*?)\n\}", clean, re.S)
        if m_fn:
            body = m_fn.group(1)
            m_match = re.search(r"\bmatch\s+n\s*\{(.*)\}", body, re.S)
            if m_match:
                block = m_match.group(1)
                for arm in re.finditer(
                    r'((?:"[^"]+"\s*\|\s*)*"[^"]+")\s*=>\s*(?:\{\s*)?"([^"]+)"',
                    block,
                    re.S,
                ):
                    lhs_strs = re.findall(r'"([^"]+)"', arm.group(1))
                    rhs = arm.group(2)
                    for src in lhs_strs:
                        self.exact_aliases[src.lower()] = rhs.lower()

    def _load_middleware(self, path: Path) -> None:
        if not path.is_file():
            return
        body = extract_blood_raw_const(path.read_text(encoding="utf-8", errors="ignore"), "CATALOG_TSV")
        cur_family: str | None = None
        for line in body.splitlines():
            cols = line.split("\t")
            if not cols:
                continue
            if cols[0] == "F" and len(cols) >= 2:
                cur_family = cols[1].strip().lower()
            elif cols[0] == "V" and cur_family and len(cols) >= 3:
                ver = cols[1].strip()
                dlls = [normalize_dll_name(d.strip()) for d in cols[2].split(",") if d.strip()]
                self.middleware_families[cur_family][ver] = dlls

    def _load_crt_forwards(self, path: Path) -> None:
        if not path.is_file():
            return
        raw = path.read_text(encoding="utf-8", errors="ignore")
        for line in extract_blood_raw_const(raw, "MSVCRT_COMPAT_TSV").splitlines():
            if line:
                self.msvcrt_compat.add(line)
        for line in extract_blood_raw_const(raw, "SHARED_TSV").splitlines():
            if "\t" not in line:
                continue
            sym, mask_s = line.split("\t", 1)
            if mask_s.isdigit():
                self.crt_shared[sym] = int(mask_s)

    def _load_d3dx_forwards(self, path: Path) -> None:
        if not path.is_file():
            return
        raw = path.read_text(encoding="utf-8", errors="ignore")
        for key, cname in (("d3dx9", "D3DX9_TSV"), ("d3dx10", "D3DX10_TSV"), ("d3dx11", "D3DX11_TSV")):
            for line in extract_blood_raw_const(raw, cname).splitlines():
                if "\t" not in line:
                    continue
                sym, ver_s = line.split("\t", 1)
                if ver_s.isdigit():
                    self.d3dx_tables[key][sym] = int(ver_s)

    def host_for_api_set(self, norm_name: str) -> str | None:
        stem = norm_name[:-4] if norm_name.endswith(".dll") else norm_name
        if "-" not in stem:
            return None
        prefix, rev = stem.rsplit("-", 1)
        if not rev.isdigit():
            return None
        return self.api_set_prefix.get(prefix)

    def canonical_dll(self, dll: str) -> str:
        n = normalize_dll_name(dll)
        if n.startswith("api-ms-win-crt-"):
            return "ucrtbase.dll"
        if n.startswith(("api-ms-win-security-dpapi-", "api-ms-win-core-dpapi-")):
            return "dpapi.dll"
        if n.startswith("api-ms-win-eventing-tdh-"):
            return "tdh.dll"
        if n.startswith((
            "api-ms-win-core-registry-",
            "api-ms-win-service-",
            "api-ms-win-eventing-",
            "api-ms-win-security-",
        )):
            return "advapi32.dll"
        if n.startswith(("api-ms-win-core-com-", "api-ms-win-core-winrt-")) or n == "iprop.dll":
            return "ole32.dll"
        if n.startswith("api-ms-win-ro-typeresolution-"):
            return "wintypes.dll"
        if n.startswith("api-ms-win-ro-metadata-"):
            return "rometadata.dll"
        if n.startswith("api-ms-win-core-version-"):
            return "version.dll"
        if n.startswith(("api-ms-win-shcore-", "api-ms-win-downlevel-shlwapi-l2-")):
            return "shcore.dll"
        if n.startswith("api-ms-win-ntuser-"):
            return "user32.dll"
        if n.startswith(("api-ms-win-core-", "api-ms-win-appmodel-")) or n == "lz32.dll":
            return "kernel32.dll"
        if n.startswith("ext-ms-win-security-credui-"):
            return "credui.dll"
        if n.startswith("ext-ms-win-security-cryptui-"):
            return "cryptui.dll"
        if n.startswith("ext-ms-win-profapi-"):
            return "profapi.dll"
        if n.startswith(("ext-ms-win-ntuser-uicontext-ext-", "ext-ms-win-gdi-dc-")):
            return "win32u.dll"
        if n.startswith("ext-ms-win-cluster-resutils-"):
            return "resutils.dll"
        if n.startswith(("ext-ms-win-wer-reporting-", "ext-ms-win-wer-wct-")):
            return "wer.dll"
        if n.startswith("ext-ms-win-dxcore-"):
            return "dxcore.dll"
        if n.startswith("ext-ms-win-dx-d3dkmt-dxcore-"):
            return n
        if n.startswith("api-ms-win-devices-config-"):
            return "setupapi.dll"
        if n.startswith(("ext-ms-", "api-ms-")):
            host = self.host_for_api_set(n)
            return self.canonical_dll(host) if host else n
        if n.startswith("oo2core_") and n.endswith(".dll"):
            return "oo2core_9_win64.dll"
        return self.exact_aliases.get(n, n)

    def crt_forward_provider(self, canon_dll: str, sym: str) -> str | None:
        if canon_dll == "msvcrt.dll":
            return "ucrtbase.dll" if sym in self.msvcrt_compat else None
        bits = {"msvcr80.dll": 1, "msvcr90.dll": 2, "msvcr100.dll": 4, "msvcr110.dll": 8}
        bit = bits.get(canon_dll, 0)
        if bit and (self.crt_shared.get(sym, 0) & bit):
            return "msvcr120.dll"
        return None

    def d3dx_forward_provider(self, canon_dll: str, sym: str) -> str | None:
        if not canon_dll.startswith("d3dx") or not canon_dll.endswith(".dll"):
            return None
        stem = canon_dll[:-4]
        if "_" not in stem:
            return None
        fam, suf = stem.split("_", 1)
        if len(suf) != 2 or not suf.isdigit():
            return None
        sdk = int(suf)
        if fam == "d3dx9" and 24 <= sdk <= 42:
            target = "d3dx9_43.dll"
        elif fam == "d3dx10" and 33 <= sdk <= 42:
            target = "d3dx10_43.dll"
        elif fam == "d3dx11" and sdk == 42:
            target = "d3dx11_43.dll"
        else:
            return None
        first = self.d3dx_tables[fam].get(sym)
        return target if first is not None and sdk >= first else None


# ---------------------------------------------------------------------------
# Routing table (mirrors `port_manifest.dll_map.DllRoutingTable`)
# ---------------------------------------------------------------------------


def parse_route(raw: str) -> tuple[str, str | None] | None:
    s = raw.strip()
    if not s:
        return None
    if ":" in s:
        pfx, rest = s.split(":", 1)
        target = rest.strip()
        if not target:
            return None
        if pfx.lower() == "builtin":
            return ("builtin", normalize_dll_name(target))
        if pfx.lower() == "alias":
            return ("alias", normalize_dll_name(target))
        return None
    low = s.lower()
    if low == "builtin":
        return ("builtin", None)
    if low in ("guest", "pe", "jit", "fallback"):
        return ("guest", None)
    if low in ("guest-only", "strict-guest"):
        return ("guest-only", None)
    if low in ("disabled", "deny", "block"):
        return ("disabled", None)
    return None


class RoutingTable:
    def __init__(self, canon: Canonicalizer, manifest: dict[str, Any]) -> None:
        self.canon = canon
        self.routes: dict[str, tuple[str, str | None]] = {
            d: ("builtin", None) for d in canon.default_builtin_overrides
        }
        self.force_all_builtins = False

        rt = manifest.get("runtime") if isinstance(manifest.get("runtime"), dict) else {}
        bo = rt.get("builtin_overrides") or manifest.get("builtin_overrides")
        if isinstance(bo, str):
            self._apply_spec(bo)

        mw = manifest.get("middleware") if isinstance(manifest.get("middleware"), dict) else {}
        for fam_raw in sorted(mw):
            val = mw[fam_raw]
            fam = fam_raw.strip().lower()
            ver: str | None = None
            mode_s: str | None = None
            if isinstance(val, dict):
                if isinstance(val.get("version"), str):
                    ver = val["version"].strip()
                if isinstance(val.get("mode"), str):
                    mode_s = val["mode"].strip()
            elif isinstance(val, str):
                r_try = parse_route(val)
                if r_try is not None:
                    mode_s = val
                elif ":" in val:
                    ver_p, mode_p = val.split(":", 1)
                    ver = ver_p.strip() or None
                    mode_s = mode_p.strip()
            if not mode_s:
                continue
            route = parse_route(mode_s)
            if route is None:
                continue
            fam_map = canon.middleware_families.get(fam, {})
            if ver and ver in fam_map:
                for d in fam_map[ver]:
                    self.routes[d] = route
            else:
                for dlist in fam_map.values():
                    for d in dlist:
                        self.routes[d] = route

        nm = manifest.get("native_modules")
        if isinstance(nm, dict):
            for dll_k in nm:
                self.routes[normalize_dll_name(str(dll_k))] = ("builtin", None)

        dlls = manifest.get("dlls")
        if isinstance(dlls, dict):
            for dll_k, r_raw in dlls.items():
                if isinstance(r_raw, str):
                    route = parse_route(r_raw)
                    if route is not None:
                        self.routes[normalize_dll_name(str(dll_k))] = route

    def _apply_spec(self, spec: str) -> None:
        t = spec.strip()
        if not t:
            return
        low = t.lower()
        if low in ("0", "none", "false"):
            self.force_all_builtins = False
            self.routes = {k: v for k, v in self.routes.items() if v[0] != "builtin"}
            return
        if low in ("1", "all"):
            self.force_all_builtins = True
            self.routes = {k: v for k, v in self.routes.items() if v[0] not in ("guest", "guest-only")}
            return
        for tok_raw in t.split(","):
            tok = tok_raw.strip()
            if not tok:
                continue
            if "=" in tok:
                lhs, rhs = tok.split("=", 1)
                route = parse_route(rhs)
                if route is not None:
                    self.routes[normalize_dll_name(lhs.strip())] = route
            elif tok.startswith(("-", "!")):
                self.routes[normalize_dll_name(tok[1:].strip())] = ("guest", None)
            else:
                self.routes[normalize_dll_name(tok)] = ("builtin", None)

    def route(self, dll: str) -> tuple[str, str | None]:
        n = normalize_dll_name(dll)
        if n in self.routes:
            return self.routes[n]
        if self.force_all_builtins:
            return ("builtin", None)
        return ("guest", None)

    def is_builtin_override(self, dll: str) -> bool:
        return self.route(dll)[0] == "builtin"

    def is_disabled(self, dll: str) -> bool:
        return self.route(dll)[0] == "disabled"

    def resolve_target_dll(self, dll: str) -> str:
        cur = normalize_dll_name(dll)
        for _ in range(4):
            r = self.routes.get(cur)
            if r is None:
                break
            if r[0] == "alias" and r[1]:
                cur = r[1]
            elif r[0] == "builtin" and r[1]:
                return self.canon.canonical_dll(r[1])
            else:
                break
        r = self.routes.get(cur)
        if r is not None and r[0] == "builtin" and r[1]:
            return self.canon.canonical_dll(r[1])
        return self.canon.canonical_dll(cur)


# ---------------------------------------------------------------------------
# Minimal stdlib PE32+ parser (imports, delay imports, exports/forwarders)
# ---------------------------------------------------------------------------


class ParsedPe:
    def __init__(
        self,
        is_dll: bool,
        imports: list[tuple[str, list[str]]],
        exports_by_name: dict[str, str | None],
        exports_by_ord: dict[int, str | None],
    ) -> None:
        self.is_dll = is_dll
        self.imports = imports  # [(dll, [sym_or_#ord, ...])]
        # value is forwarder string or None for normal RVA export
        self.exports_by_name = exports_by_name
        self.exports_by_ord = exports_by_ord


def _rva_to_off(
    rva: int,
    size_of_headers: int,
    sections: list[tuple[int, int, int, int]],
    data_len: int,
) -> int | None:
    if rva < size_of_headers and rva < data_len:
        return rva
    for s_rva, s_vsize, s_raw_off, s_raw_size in sections:
        if rva < s_rva:
            continue
        delta = rva - s_rva
        span = max(s_vsize, s_raw_size)
        if delta < span and delta < s_raw_size:
            off = s_raw_off + delta
            return off if off < data_len else None
    return None


def _read_cstr(data: bytes, off: int | None) -> str | None:
    if off is None or off < 0 or off >= len(data):
        return None
    end = data.find(b"\x00", off)
    if end == -1:
        end = len(data)
    return data[off:end].decode("utf-8", errors="replace")


def parse_pe32plus(path: Path) -> tuple[str, ParsedPe | None]:
    """Return ('ok', ParsedPe), ('wrong_arch', None), or ('not_pe', None)."""
    try:
        data = path.read_bytes()
    except OSError:
        return ("not_pe", None)
    n = len(data)
    if n < 0x40 or data[:2] != b"MZ":
        return ("not_pe", None)
    e_lfanew = struct.unpack_from("<I", data, 0x3C)[0]
    if e_lfanew + 24 > n or data[e_lfanew : e_lfanew + 4] != b"PE\x00\x00":
        return ("not_pe", None)
    coff_off = e_lfanew + 4
    machine, num_sec, _ts, _sym, _nsym, opt_size, chars = struct.unpack_from("<HHIIIHH", data, coff_off)
    opt_off = coff_off + 20
    if opt_size < 2 or opt_off + opt_size > n:
        return ("not_pe", None)
    magic = struct.unpack_from("<H", data, opt_off)[0]
    if machine != IMAGE_FILE_MACHINE_AMD64 or magic != IMAGE_NT_OPTIONAL_HDR64_MAGIC:
        return ("wrong_arch", None)
    if opt_size < 112:
        return ("not_pe", None)
    image_base = struct.unpack_from("<Q", data, opt_off + 24)[0]
    size_of_image, size_of_headers = struct.unpack_from("<II", data, opt_off + 56)
    nrva = min(struct.unpack_from("<I", data, opt_off + 108)[0], 16)
    dirs: list[tuple[int, int]] = []
    for i in range(16):
        if i < nrva and opt_off + 112 + i * 8 + 8 <= n:
            dirs.append(struct.unpack_from("<II", data, opt_off + 112 + i * 8))
        else:
            dirs.append((0, 0))
    sec_off = opt_off + opt_size
    sections: list[tuple[int, int, int, int]] = []
    for i in range(num_sec):
        so = sec_off + i * 40
        if so + 40 > n:
            break
        vsize, srva, rsize, roff = struct.unpack_from("<IIII", data, so + 8)
        sections.append((srva, vsize, roff, rsize))

    def r2o(rva: int) -> int | None:
        return _rva_to_off(rva, size_of_headers, sections, n)

    def read_thunks(int_rva: int, iat_rva: int) -> list[str]:
        base = int_rva if int_rva != 0 else iat_rva
        if base == 0:
            return []
        syms: list[str] = []
        idx = 0
        while True:
            off = r2o(base + idx * 8)
            if off is None or off + 8 > n:
                break
            thunk = struct.unpack_from("<Q", data, off)[0]
            if thunk == 0:
                break
            if thunk & (1 << 63):
                syms.append(f"#{thunk & 0xFFFF}")
            else:
                hn_rva = thunk & 0x7FFF_FFFF
                name = _read_cstr(data, r2o(hn_rva + 2))
                if name:
                    syms.append(name)
            idx += 1
            if idx > 1_000_000:
                break
        return syms

    imports: list[tuple[str, list[str]]] = []

    # Regular imports (DataDirectory[1])
    imp_rva, _imp_sz = dirs[IMAGE_DIR_IMPORT]
    if imp_rva != 0:
        idx = 0
        while True:
            off = r2o(imp_rva + idx * 20)
            if off is None or off + 20 > n:
                break
            int_rva, _t, _fc, name_rva, iat_rva = struct.unpack_from("<IIIII", data, off)
            if int_rva == 0 and name_rva == 0 and iat_rva == 0:
                break
            dll = _read_cstr(data, r2o(name_rva)) or ""
            entries = read_thunks(int_rva, iat_rva)
            if dll:
                imports.append((dll, entries))
            idx += 1

    # Delay-load imports (DataDirectory[13])
    dimp_rva, _dimp_sz = dirs[IMAGE_DIR_DELAY_IMPORT]
    if dimp_rva != 0:
        idx = 0
        while True:
            off = r2o(dimp_rva + idx * 32)
            if off is None or off + 32 > n:
                break
            attrs, name_r, _mh, iat_r, int_r, _bi, _ui, _ts = struct.unpack_from("<IIIIIIII", data, off)
            if name_r == 0:
                break
            if (attrs & 1) == 0:
                # Legacy VA-based descriptor
                if name_r < image_base or name_r >= image_base + size_of_image:
                    idx += 1
                    continue
                name_r -= image_base
                iat_r = (iat_r - image_base) if iat_r >= image_base else 0
                int_r = (int_r - image_base) if int_r >= image_base else 0
            dll = _read_cstr(data, r2o(name_r)) or ""
            entries = read_thunks(int_r, iat_r)
            if dll:
                imports.append((dll, entries))
            idx += 1

    # Exports (DataDirectory[0])
    exports_by_name: dict[str, str | None] = {}
    exports_by_ord: dict[int, str | None] = {}
    exp_rva, exp_sz = dirs[IMAGE_DIR_EXPORT]
    if exp_rva != 0:
        eoff = r2o(exp_rva)
        if eoff is not None and eoff + 40 <= n:
            ord_base, n_funcs, n_names, funcs_rva, names_rva, ords_rva = struct.unpack_from(
                "<IIIIII", data, eoff + 16
            )
            names_by_idx: dict[int, list[str]] = defaultdict(list)
            for i in range(min(n_names, n // 4)):
                no = r2o(names_rva + i * 4)
                oo = r2o(ords_rva + i * 2)
                if no is None or oo is None or no + 4 > n or oo + 2 > n:
                    break
                nr = struct.unpack_from("<I", data, no)[0]
                oi = struct.unpack_from("<H", data, oo)[0]
                nm = _read_cstr(data, r2o(nr))
                if nm:
                    names_by_idx[oi].append(nm)
            for i in range(min(n_funcs, n // 4)):
                fo = r2o(funcs_rva + i * 4)
                if fo is None or fo + 4 > n:
                    break
                frva = struct.unpack_from("<I", data, fo)[0]
                if frva == 0:
                    continue
                fwd: str | None = None
                if exp_rva <= frva < exp_rva + exp_sz:
                    fwd = _read_cstr(data, r2o(frva))
                ordinal = ord_base + i
                exports_by_ord[ordinal] = fwd
                for nm in names_by_idx.get(i, ()):
                    exports_by_name[nm] = fwd

    return ("ok", ParsedPe(bool(chars & IMAGE_FILE_DLL), imports, exports_by_name, exports_by_ord))


def parse_forwarder(fwd: str) -> tuple[str, str] | None:
    if "." not in fwd:
        return None
    dll_p, sym_p = fwd.rsplit(".", 1)
    if not dll_p or not sym_p or dll_p.strip() != dll_p or sym_p.strip() != sym_p:
        return None
    if sym_p.startswith("#"):
        num = sym_p[1:]
        if not num.isdigit() or num.startswith("0") or int(num) == 0:
            return None
        return (dll_p, sym_p)
    return (dll_p, sym_p)


# ---------------------------------------------------------------------------
# Catalogs & `blood/packages/win32-*/` export index
# ---------------------------------------------------------------------------


CONST_STR_RE = re.compile(r'\bconst\s+([A-Z0-9_]+)\s*:\s*str\s*=\s*"([^"\\\n]*)"')
CONST_STR_ARR_RE = re.compile(r'\bconst\s+([A-Z0-9_]+)\s*:\s*\[str\s*;\s*\d+\]\s*=\s*\[(.*?)\]', re.S)
CONST_TUP2_RE = re.compile(
    r'\bconst\s+([A-Z0-9_]+)\s*:\s*\[\(str\s*,\s*str\)\s*;\s*\d+\]\s*=\s*\[(.*?)\]', re.S
)
CONST_TUP4_RE = re.compile(
    r'\bconst\s+([A-Z0-9_]+)\s*:\s*\[\(str\s*,\s*str\s*,\s*str\s*,\s*str\)\s*;\s*\d+\]\s*=\s*\[(.*?)\]',
    re.S,
)
STR_LIT_RE = re.compile(r'"([^"\\\n]*)"')
IDENT_OR_STR_RE = re.compile(r'"([^"\\\n]*)"|\b([A-Z][A-Z0-9_]{1,})\b')
FN_EXPNAME_RE = re.compile(r'\bfn\s+export_name[a-zA-Z0-9_]*\s*\([^{]*\{(.*?)\n\}', re.S)
EX_CALL_RE = re.compile(
    r'\bex(?:_ord)?\s*\(\s*("[^"\\\n]*"|[A-Z][A-Z0-9_]+)\s*,\s*"([^"\\\n]+)"(?:\s*,\s*(\d+)(?:u\d+)?)?'
)
EX_NONAME_RE = re.compile(
    r'\bex_noname\s*\(\s*("[^"\\\n]*"|[A-Z][A-Z0-9_]+)\s*,\s*(\d+)(?:u\d+)?'
)
REG_EXPORT_RE = re.compile(
    r'\bregister_export\s*\(\s*("[^"\\\n]*"|[A-Z][A-Z0-9_]+)\s*,\s*\.(Name|Ordinal)\s*\(\s*([^)]+?)\s*\)'
)
REG_FORWARD_RE = re.compile(
    r'\bregister_forward\s*\(\s*("[^"\\\n]*"|[A-Z][A-Z0-9_]+)\s*,\s*\.(Name|Ordinal)\s*\(\s*([^)]+?)\s*\)\s*,'
    r'\s*("[^"\\\n]*"|[A-Z][A-Z0-9_]+)\s*,\s*\.(Name|Ordinal)\s*\(\s*([^)]+?)\s*\)'
)
CRT_SPEC_RE = re.compile(r'\bCrtExportSpec\s*\{\s*name\s*:\s*"([^"\\\n]+)"\s*,\s*dll_mask\s*:\s*([A-Za-z0-9_| ]+)\}')
STRUCT_DLL_NAME_RE = re.compile(
    r'\bdll\s*:\s*("[^"\\\n]*"|[A-Z][A-Z0-9_]+)\s*,\s*(?:name|symbol)\s*:\s*"([^"\\\n]+)"'
)
CALL_ARGS_RE = re.compile(r'\bregister_[a-zA-Z0-9_]*\s*\(([^;{}]{1,400})\)')
FN_ENUM_NAME_RE = re.compile(r'\bfn\s+[A-Za-z0-9_]*Export\.name\s*\([^{]*\{(.*?)\n\}', re.S)
RAW_ARR_HDR_RE = re.compile(r'\bconst\s+([A-Z0-9_]+)\s*:\s*\[str\s*;\s*\d+\]\s*=\s*\[(.*?)\]', re.S)
EXPORT_FILE_HINTS = (
    "register_export",
    "register_forward",
    "register_alias",
    "register_dll",
    "EXPORT_",
    "EXPORTS",
    "SLICE_DLL_NAMES",
    "export_name",
    "DATA_EXPORT",
    "FORWARD",
    "CrtExportSpec",
    "entry_at",
    "entry_bucket",
    "_DLL:",
    "DLL_",
)


def _resolve_tok(tok: str, consts: dict[str, str]) -> str | None:
    t = tok.strip()
    if t.endswith(".clone()"):
        t = t[:-8].strip()
    if len(t) >= 2 and t[0] == '"' and t[-1] == '"':
        return t[1:-1]
    return consts.get(t)


def _parse_u16_tok(tok: str) -> int | None:
    t = tok.strip()
    for suf in ("u16", "u32", "u64"):
        if t.endswith(suf):
            t = t[: -len(suf)]
            break
    return int(t) if t.isdigit() and int(t) > 0 else None


def _match_array_to_dll(
    arr_name: str,
    explicit_bindings: dict[str, set[str]],
    dll_consts: dict[str, str],
    pkg_dlls: set[str],
    pkg_name: str,
) -> set[str]:
    if arr_name in explicit_bindings:
        return set(explicit_bindings[arr_name])
    stem = arr_name
    for suf in (
        "_EXPORT_NAMES",
        "_EXPORT_SYMS",
        "_DATA_EXPORTS",
        "_DATA_NAMES",
        "_EXPORTS",
        "_NAMES",
        "_SYMS",
        "_SYMBOLS",
    ):
        if stem.endswith(suf):
            stem = stem[: -len(suf)]
            break
    if stem:
        for cand in (f"{stem}_DLL", f"DLL_{stem}", f"{stem}_DLL_NAME", f"DLL_{stem}_NAME", stem):
            if cand in dll_consts:
                return {dll_consts[cand]}
        # Also match normalized const stem (e.g. COHTML -> cohtml_windowsdesktop.dll).
        low_stem = stem.lower().replace("_", "")
        hits = [
            d for d in pkg_dlls
            if d.rsplit(".", 1)[0].replace("_", "").replace("-", "").startswith(low_stem)
        ]
        if len(hits) == 1:
            return {hits[0]}
    if pkg_name == "win32-kernel32":
        return {"kernel32.dll", "kernelbase.dll"}
    if len(pkg_dlls) == 1:
        return set(pkg_dlls)
    return set()


def scan_win32_package(
    pkg_dir: Path,
    pkg_name: str,
    canon: Canonicalizer,
    wanted_dlls: set[str] | None,
    known_apis: set[tuple[str, str]] | None = None,
) -> tuple[set[str], set[tuple[str, str]], dict[tuple[str, str], tuple[str, str]]]:
    """Return (owned_dlls, {(canon_dll, sym)}, {(canon_dll, sym): (tgt_dll, tgt_sym)})."""
    consts: dict[str, str] = {}
    str_arrs: dict[str, list[str]] = {}
    str_arr_refs: dict[str, list[str]] = {}
    arr_comment_pairs: dict[str, list[tuple[str, str]]] = {}
    tup2_arrs: dict[str, list[tuple[str, str]]] = {}
    tup4_arrs: dict[str, list[tuple[str, str, str, str]]] = {}
    fn_exp_syms: list[str] = []
    clean_files: list[str] = []
    raw_dll_lits: set[str] = set()

    for fp in sorted(pkg_dir.glob("*.blood")):
        if fp.name.endswith("_tests.blood"):
            continue
        try:
            raw = fp.read_text(encoding="utf-8", errors="ignore")
        except OSError:
            continue
        if not any(h in raw for h in EXPORT_FILE_HINTS):
            continue
        clean = strip_blood_line_comments(raw)
        clean_files.append(clean)
        for m in CONST_STR_RE.finditer(clean):
            k, v = m.group(1), m.group(2)
            consts[k] = v
            if is_dll_literal(v):
                raw_dll_lits.add(v.lower())
        for m in STR_LIT_RE.finditer(clean):
            v = m.group(1)
            if is_dll_literal(v):
                raw_dll_lits.add(v.lower())
        # Parse inline `// foo.dll (...)` section markers inside combined `[str; N]` tables.
        for rm in RAW_ARR_HDR_RE.finditer(raw):
            aname = rm.group(1)
            body = rm.group(2)
            if ".dll" not in body.lower() and ".ocx" not in body.lower() and ".drv" not in body.lower():
                continue
            cur_dll: str | None = None
            cpairs: list[tuple[str, str]] = []
            saw_marker = False
            for line in body.splitlines():
                ls = line.strip()
                if ls.startswith("//"):
                    dm = re.search(r"([A-Za-z0-9_.\-]+\.(?:dll|drv|cpl|acm|ax|ocx|tlb))\b", ls, re.I)
                    if dm:
                        cur_dll = canon.canonical_dll(dm.group(1))
                        saw_marker = True
                    continue
                if cur_dll is not None:
                    code_part = line.split("//", 1)[0]
                    for sm in STR_LIT_RE.finditer(code_part):
                        if sm.group(1):
                            cpairs.append((cur_dll, sm.group(1)))
            if saw_marker and cpairs:
                arr_comment_pairs[aname] = cpairs

    if not clean_files:
        return set(), set(), {}

    # Fast pre-filter: if caller restricted to `wanted_dlls`, skip packages that do
    # not mention any canonicalized DLL in `wanted_dlls`.
    if wanted_dlls is not None:
        canon_lits = {canon.canonical_dll(d) for d in raw_dll_lits} | {normalize_dll_name(d) for d in raw_dll_lits}
        if not (canon_lits & wanted_dlls):
            return set(), set(), {}

    dll_consts: dict[str, str] = {}
    pkg_dlls: set[str] = set()
    reg_dlls: set[str] = set()
    for k, v in consts.items():
        if not is_dll_literal(v):
            continue
        cd = canon.canonical_dll(v)
        if ("DLL" in k or k.endswith("_MOD")) and not k.startswith("FWD") and "TARGET" not in k and "FALLBACK" not in k:
            dll_consts[k] = cd
            pkg_dlls.add(cd)

    pairs: set[tuple[str, str]] = set()
    forwards: dict[tuple[str, str], tuple[str, str]] = {}
    explicit_bindings: dict[str, set[str]] = defaultdict(set)

    for clean in clean_files:
        for m in CONST_STR_ARR_RE.finditer(clean):
            aname = m.group(1)
            body = m.group(2)
            lits = STR_LIT_RE.findall(body)
            str_arrs[aname] = lits
            refs: list[str] = []
            for tm in IDENT_OR_STR_RE.finditer(body):
                if tm.group(1) is not None:
                    refs.append(tm.group(1))
                elif tm.group(2) in consts:
                    refs.append(consts[tm.group(2)])
            str_arr_refs[aname] = refs
            if aname in ("SLICE_DLL_NAMES", "NEW_BUILTIN_DLL_NAMES") or (
                "DLL_NAME" in aname and refs and all(is_dll_literal(r) for r in refs)
            ):
                for r in refs:
                    if is_dll_literal(r):
                        cd = canon.canonical_dll(r)
                        pkg_dlls.add(cd)
                        reg_dlls.add(cd)

        for m in CONST_TUP2_RE.finditer(clean):
            aname = m.group(1)
            if "ERR" in aname or "MSG" in aname or "MIME" in aname:
                continue
            items: list[tuple[str, str]] = []
            for pm in re.finditer(r'\(\s*("[^"\\\n]*"|[A-Z][A-Z0-9_]+)\s*,\s*"([^"\\\n]+)"\s*\)', m.group(2)):
                dv = _resolve_tok(pm.group(1), consts)
                if dv and is_dll_literal(dv):
                    items.append((canon.canonical_dll(dv), pm.group(2)))
            if items:
                tup2_arrs[aname] = items

        for m in CONST_TUP4_RE.finditer(clean):
            items4: list[tuple[str, str, str, str]] = []
            for pm in re.finditer(
                r'\(\s*("[^"\\\n]*"|[A-Z][A-Z0-9_]+)\s*,\s*"([^"\\\n]+)"\s*,\s*'
                r'("[^"\\\n]*"|[A-Z][A-Z0-9_]+)\s*,\s*"([^"\\\n]+)"\s*\)',
                m.group(2),
            ):
                d1 = _resolve_tok(pm.group(1), consts)
                d2 = _resolve_tok(pm.group(3), consts)
                if d1 and d2 and is_dll_literal(d1) and is_dll_literal(d2):
                    items4.append((canon.canonical_dll(d1), pm.group(2), canon.canonical_dll(d2), pm.group(4)))
            if items4:
                tup4_arrs[m.group(1)] = items4

        for m in FN_EXPNAME_RE.finditer(clean):
            fn_exp_syms.extend(s for s in STR_LIT_RE.findall(m.group(1)) if s)
        for m in FN_ENUM_NAME_RE.finditer(clean):
            fn_exp_syms.extend(s for s in STR_LIT_RE.findall(m.group(1)) if s)

        for m in EX_CALL_RE.finditer(clean):
            dv = _resolve_tok(m.group(1), consts)
            if dv and is_dll_literal(dv):
                cd = canon.canonical_dll(dv)
                pkg_dlls.add(cd)
                pairs.add((cd, m.group(2)))
                if m.group(3) and int(m.group(3)) > 0:
                    pairs.add((cd, f"#{int(m.group(3))}"))

        for m in EX_NONAME_RE.finditer(clean):
            dv = _resolve_tok(m.group(1), consts)
            if dv and is_dll_literal(dv) and int(m.group(2)) > 0:
                cd = canon.canonical_dll(dv)
                pkg_dlls.add(cd)
                pairs.add((cd, f"#{int(m.group(2))}"))

        for m in STRUCT_DLL_NAME_RE.finditer(clean):
            dv = _resolve_tok(m.group(1), consts)
            if dv and is_dll_literal(dv):
                cd = canon.canonical_dll(dv)
                pkg_dlls.add(cd)
                pairs.add((cd, m.group(2)))

        for m in REG_EXPORT_RE.finditer(clean):
            dv = _resolve_tok(m.group(1), consts)
            if not dv or not is_dll_literal(dv):
                continue
            cd = canon.canonical_dll(dv)
            pkg_dlls.add(cd)
            reg_dlls.add(cd)
            if m.group(2) == "Name":
                sv = _resolve_tok(m.group(3), consts)
                if sv:
                    pairs.add((cd, sv))
            else:
                ov = _parse_u16_tok(m.group(3))
                if ov:
                    pairs.add((cd, f"#{ov}"))

        for m in REG_FORWARD_RE.finditer(clean):
            d1 = _resolve_tok(m.group(1), consts)
            d2 = _resolve_tok(m.group(4), consts)
            if not d1 or not d2 or not is_dll_literal(d1) or not is_dll_literal(d2):
                continue
            cd1, cd2 = canon.canonical_dll(d1), canon.canonical_dll(d2)
            pkg_dlls.add(cd1)
            k1 = _resolve_tok(m.group(3), consts) if m.group(2) == "Name" else (
                f"#{_parse_u16_tok(m.group(3))}" if _parse_u16_tok(m.group(3)) else None
            )
            k2 = _resolve_tok(m.group(6), consts) if m.group(5) == "Name" else (
                f"#{_parse_u16_tok(m.group(6))}" if _parse_u16_tok(m.group(6)) else None
            )
            if k1 and k2:
                pairs.add((cd1, k1))
                forwards[(cd1, k1)] = (cd2, k1 if k2 == "=" else k2)

        for m in CRT_SPEC_RE.finditer(clean):
            sym = m.group(1)
            mask_expr = m.group(2)
            for tag, cd in (
                ("UCRT", "ucrtbase.dll"),
                ("MSVCRT", "msvcrt.dll"),
                ("VCRT", "vcruntime140.dll"),
                ("VCRUNTIME140_1", "vcruntime140_1.dll"),
                ("VCRUNTIME140", "vcruntime140.dll"),
                ("ALL_CORE", "ucrtbase.dll"),
            ):
                if tag in mask_expr:
                    pairs.add((cd, sym))
            if "ALL_CORE" in mask_expr:
                pairs.add(("msvcrt.dll", sym))
                pairs.add(("vcruntime140.dll", sym))

        for m in CALL_ARGS_RE.finditer(clean):
            args_s = m.group(1)
            toks = [t.strip().removeprefix("mut ").strip() for t in args_s.split(",")]
            found_dlls = []
            found_arrs = []
            for t in toks:
                dv = _resolve_tok(t, consts)
                if dv and is_dll_literal(dv):
                    found_dlls.append(canon.canonical_dll(dv))
                elif t.isupper() and "_" in t:
                    found_arrs.append(t)
            if len(found_dlls) == 1:
                for an in found_arrs:
                    explicit_bindings[an].add(found_dlls[0])

    # Tuple arrays
    for aname, items in tup2_arrs.items():
        for cd, sym in items:
            pkg_dlls.add(cd)
            pairs.add((cd, sym))
    for aname, items4 in tup4_arrs.items():
        for cd1, s1, cd2, s2 in items4:
            pkg_dlls.add(cd1)
            pairs.add((cd1, s1))
            forwards[(cd1, s1)] = (cd2, s1 if s2 == "=" else s2)

    # 3-tuple / 4-tuple single-DLL forward arrays: ("Src", "target.dll", "Tgt")
    for clean in clean_files:
        for m in re.finditer(
            r'\(\s*"([^"\\\n]+)"\s*,\s*"([A-Za-z0-9_.\-]+\.(?:dll|drv|cpl|acm|ax|ocx|tlb))"\s*,\s*"([^"\\\n]+)"\s*\)',
            clean,
        ):
            s1, td, s2 = m.group(1), m.group(2), m.group(3)
            if is_dll_literal(s1):
                continue
            if len(pkg_dlls) == 1:
                cd1 = next(iter(pkg_dlls))
                pairs.add((cd1, s1))
                forwards[(cd1, s1)] = (canon.canonical_dll(td), s1 if s2 == "=" else s2)

    # Parallel `EXPORT_DLLS` / `EXPORT_NAMES` and `FORWARD_*` arrays.
    parallel_handled: set[str] = set()
    for aname, lits in str_arrs.items():
        if not lits:
            continue
        if aname.endswith("EXPORT_NAMES"):
            pfx = aname[: -len("EXPORT_NAMES")]
            dll_arr_name = f"{pfx}EXPORT_DLLS"
            drefs = str_arr_refs.get(dll_arr_name)
            if drefs and len(drefs) == len(lits) and all(is_dll_literal(x) for x in drefs):
                for dv, sym in zip(drefs, lits):
                    if sym:
                        cd = canon.canonical_dll(dv)
                        pkg_dlls.add(cd)
                        pairs.add((cd, sym))
                parallel_handled.add(aname)
        elif aname.endswith("FORWARD_NAMES"):
            pfx = aname[: -len("FORWARD_NAMES")]
            td_refs = str_arr_refs.get(f"{pfx}FORWARD_TARGET_DLLS") or str_arr_refs.get(f"{pfx}FORWARD_DLLS")
            tn_refs = str_arr_refs.get(f"{pfx}FORWARD_TARGET_NAMES") or str_arr_refs.get(f"{pfx}FORWARD_TARGETS")
            src_dlls = reg_dlls if len(reg_dlls) == 1 else (pkg_dlls if len(pkg_dlls) == 1 else set())
            if src_dlls and td_refs and len(td_refs) == len(lits):
                sd = next(iter(src_dlls))
                for idx, sym in enumerate(lits):
                    td = td_refs[idx]
                    tn = tn_refs[idx] if (tn_refs and len(tn_refs) == len(lits)) else sym
                    if sym and is_dll_literal(td):
                        pairs.add((sd, sym))
                        forwards[(sd, sym)] = (canon.canonical_dll(td), sym if tn == "=" else tn)
                parallel_handled.add(aname)

    # Named `[str; N]` export tables
    primary_dlls = reg_dlls if reg_dlls else pkg_dlls
    # Infer primary DLL from package name when a single-DLL extension also declares a forward-target DLL const.
    pkg_stem_dlls: set[str] = set()
    if pkg_name.startswith("win32-") and not pkg_name.startswith("win32-t3-"):
        core_part = pkg_name[len("win32-"):].split("-", 1)[0]
        if core_part:
            cand_cd = canon.canonical_dll(core_part + ".dll")
            if cand_cd in pkg_dlls:
                pkg_stem_dlls.add(cand_cd)

    def bind_untagged_syms(syms: list[str], fallback_dlls: set[str]) -> None:
        if len(fallback_dlls) == 1:
            cd = next(iter(fallback_dlls))
            for sym in syms:
                if sym:
                    pairs.add((cd, sym))
            return
        if known_apis and fallback_dlls:
            for sym in syms:
                if not sym:
                    continue
                for cd in fallback_dlls:
                    if (cd, sym) in known_apis:
                        pairs.add((cd, sym))

    for aname, lits in str_arrs.items():
        if not lits or aname in parallel_handled:
            continue
        if aname in ("SLICE_DLL_NAMES", "NEW_BUILTIN_DLL_NAMES", "NEW_BUILTIN_DOTTED_ALIASES"):
            continue
        if "DLL" in aname and all(is_dll_literal(x) for x in lits):
            continue
        if not any(tok in aname for tok in ("EXPORT", "SYM", "FUNC", "NAME", "ALIAS", "FORWARD")):
            continue
        if any(bad in aname for bad in ("ERR", "MSG", "WEEKDAY", "MONTH", "DAY_", "LOCALE", "TIMEZONE", "CLASS", "MIME", "STATUS", "EVENT", "FILTER", "TAG", "REG_", "TARGET", "SOFTWARE_", "ENV_")):
            continue
        if aname in arr_comment_pairs and len(arr_comment_pairs[aname]) >= len(lits) // 2:
            for cd, sym in arr_comment_pairs[aname]:
                pkg_dlls.add(cd)
                pairs.add((cd, sym))
            continue
        target_dlls = _match_array_to_dll(aname, explicit_bindings, dll_consts, pkg_dlls, pkg_name)
        if not target_dlls and len(reg_dlls) == 1 and (len(pkg_dlls) <= 1 or reg_dlls == pkg_stem_dlls):
            target_dlls = set(reg_dlls)
        if not target_dlls and len(pkg_stem_dlls) == 1:
            target_dlls = set(pkg_stem_dlls)
        if target_dlls:
            for cd in target_dlls:
                for sym in lits:
                    if sym:
                        pairs.add((cd, sym))
        else:
            # Multi-DLL combined export table: also try matching raw DLL literals in package via `known_apis`.
            cand_dlls = primary_dlls | pkg_dlls
            if not cand_dlls:
                cand_dlls = {canon.canonical_dll(d) for d in raw_dll_lits}
            bind_untagged_syms(lits, cand_dlls)

    # `export_name*` / `*Export.name` function matches
    if fn_exp_syms:
        if pkg_name == "win32-kernel32":
            target_dlls = {"kernel32.dll", "kernelbase.dll"}
        elif len(primary_dlls) == 1:
            target_dlls = set(primary_dlls)
        elif len(pkg_stem_dlls) == 1:
            target_dlls = set(pkg_stem_dlls)
        elif len(pkg_dlls) == 1:
            target_dlls = set(pkg_dlls)
        else:
            target_dlls = primary_dlls | pkg_dlls
        bind_untagged_syms(fn_exp_syms, target_dlls)

    # Special pre-W2 `win32-kernel32` mirrors `kernel32.dll` onto `kernelbase.dll`.
    if pkg_name == "win32-kernel32":
        pkg_dlls.update(("kernel32.dll", "kernelbase.dll"))
        extra_kb = {("kernelbase.dll", s) for d, s in pairs if d == "kernel32.dll"}
        pairs.update(extra_kb)

    return pkg_dlls, pairs, forwards


class ExportCatalog:
    def __init__(self, repo_root: Path, shard_spec: dict[str, Any], canon: Canonicalizer) -> None:
        self.repo_root = repo_root
        self.canon = canon
        self.shard_spec = shard_spec
        self.sharded_pkg_to_shard: dict[str, str] = {}
        self.shard_by_prefix: dict[str, dict[str, Any]] = {}
        self.shard_alias: dict[str, str] = {}
        self.leaf_order: dict[str, tuple[int, int]] = {}
        self.leaf_meta: dict[str, dict[str, Any]] = {}

        reg_order: list[str] = list(shard_spec.get("registration_order", []))
        reg_idx = {pfx: i for i, pfx in enumerate(reg_order)}

        for s in shard_spec["shards"]:
            pfx = s["rt_prefix"]
            self.shard_by_prefix[pfx] = s
            for a in (pfx, s["domain"], s["package"], s["namespace"]):
                self.shard_alias[a.lower()] = pfx
            r_i = reg_idx.get(pfx, s.get("id", 999))
            for p_i, leaf in enumerate(s["packages"]):
                self.sharded_pkg_to_shard[leaf["pkg"]] = pfx
                self.leaf_order[leaf["pkg"]] = (r_i, p_i)
                self.leaf_meta[leaf["pkg"]] = leaf

        self.direct_w25_pkgs: set[str] = {d["pkg"] for d in shard_spec.get("direct_w25", [])}
        self.ordered_sharded_pkgs: list[str] = sorted(
            self.sharded_pkg_to_shard, key=lambda p: self.leaf_order[p]
        )

        # Forward and supplement tables
        self.ver_forwards: dict[tuple[str, str], tuple[str, str]] = {}
        self.supp_forwards: dict[tuple[str, str], tuple[str, str]] = {}
        self.supp_stubs: set[tuple[str, str]] = set()
        self.known_apis: set[tuple[str, str]] = set()
        self.known_api_ordinals: set[tuple[str, str]] = set()
        self.ordinal_to_sym: dict[tuple[str, str], str] = {}

        self._load_versioned_forwards(repo_root / "blood" / "data" / "versioned_forwards.tsv")
        self._load_supplement_exports(repo_root / "db" / "wine12_exports.tsv")
        self._load_win32_apis(repo_root / "db" / "win32_apis.tsv")

        # Populated on demand by `index_win32_packages(wanted_dlls)`
        self.export_owner: dict[tuple[str, str], str] = {}
        self.export_owner_ci: dict[tuple[str, str], str] = {}
        self.pkg_forwards: dict[tuple[str, str], tuple[str, str]] = {}
        self.dll_to_pkgs: dict[str, set[str]] = defaultdict(set)

    def _load_versioned_forwards(self, path: Path) -> None:
        if not path.is_file():
            return
        with path.open(encoding="utf-8", errors="ignore") as fh:
            for idx, line in enumerate(fh):
                line = line.rstrip("\r\n")
                if idx == 0 or not line:
                    continue
                cols = line.split("\t")
                if len(cols) < 5:
                    continue
                dll, sym, ordinal, tdll, tkey = cols[:5]
                cd = self.canon.canonical_dll(dll)
                nd = normalize_dll_name(dll)
                ctd = self.canon.canonical_dll(tdll)
                tgt = (ctd, sym if tkey == "=" else tkey)
                self.ver_forwards[(nd, sym)] = tgt
                self.ver_forwards[(cd, sym)] = tgt
                if ordinal != "-" and ordinal.isdigit() and int(ordinal) > 0:
                    okey = f"#{int(ordinal)}"
                    self.ver_forwards[(nd, okey)] = tgt
                    self.ver_forwards[(cd, okey)] = tgt

    def _load_supplement_exports(self, path: Path) -> None:
        if not path.is_file():
            return
        with path.open(encoding="utf-8", errors="ignore") as fh:
            for idx, line in enumerate(fh):
                line = line.rstrip("\r\n")
                if idx == 0 or not line:
                    continue
                cols = line.split("\t")
                if len(cols) < 5:
                    continue
                mod, key, ordinal, route, target = cols[:5]
                cd = self.canon.canonical_dll(mod)
                nd = normalize_dll_name(mod)
                if route in ("stub", "syscall"):
                    self.supp_stubs.add((nd, key))
                    self.supp_stubs.add((cd, key))
                    if ordinal != "-" and ordinal.isdigit() and int(ordinal) > 0:
                        self.supp_stubs.add((nd, f"#{int(ordinal)}"))
                        self.supp_stubs.add((cd, f"#{int(ordinal)}"))
                elif route.endswith(".dll"):
                    ctd = self.canon.canonical_dll(route)
                    tgt = (ctd, key if target == "=" else target)
                    self.supp_forwards[(nd, key)] = tgt
                    self.supp_forwards[(cd, key)] = tgt
                    if ordinal != "-" and ordinal.isdigit() and int(ordinal) > 0:
                        self.supp_forwards[(nd, f"#{int(ordinal)}")] = tgt
                        self.supp_forwards[(cd, f"#{int(ordinal)}")] = tgt

    def _load_win32_apis(self, path: Path) -> None:
        if not path.is_file():
            return
        with path.open(encoding="utf-8", errors="ignore") as fh:
            for idx, line in enumerate(fh):
                line = line.rstrip("\r\n")
                if idx == 0 or not line:
                    continue
                cols = line.split("\t")
                if len(cols) < 3:
                    continue
                dll, sym, ordinal = cols[0], cols[1], cols[2]
                cd = self.canon.canonical_dll(dll)
                self.known_apis.add((cd, sym))
                self.known_apis.add((cd, sym.lower()))
                if ordinal != "-" and ordinal.isdigit() and int(ordinal) > 0:
                    okey = f"#{int(ordinal)}"
                    self.known_api_ordinals.add((cd, okey))
                    if sym and not sym.startswith("#") and (cd, okey) not in self.ordinal_to_sym:
                        self.ordinal_to_sym[(cd, okey)] = sym

    def index_win32_packages(self, wanted_dlls: set[str] | None) -> None:
        pkgs_root = self.repo_root / "blood" / "packages"
        if not pkgs_root.is_dir():
            return
        all_w = sorted(
            p.name
            for p in pkgs_root.iterdir()
            if p.is_dir() and not p.is_symlink() and p.name.startswith("win32-") and (p / "package.blood").is_file()
        )
        sharded_set = set(self.sharded_pkg_to_shard)
        pre_w2 = [
            p for p in all_w
            if p not in sharded_set
            and p not in self.direct_w25_pkgs
            and p not in SKIP_WIN32_PKGS
            and not p.startswith(("win32-shard-", "win32-wave"))
        ]
        # Register pre-W2 first, then direct W2-W5, then sharded leaves in registration order.
        ordered = pre_w2 + sorted(self.direct_w25_pkgs) + self.ordered_sharded_pkgs
        for pkg in ordered:
            pdir = pkgs_root / pkg
            if not pdir.is_dir():
                continue
            owned_dlls, pairs, fwds = scan_win32_package(
                pdir, pkg, self.canon, wanted_dlls, self.known_apis
            )
            for cd in owned_dlls:
                self.dll_to_pkgs[cd].add(pkg)
            for cd, sym in pairs:
                k = (cd, sym)
                if k not in self.export_owner:
                    self.export_owner[k] = pkg
                kci = (cd, sym.lower())
                if kci not in self.export_owner_ci:
                    self.export_owner_ci[kci] = pkg
            for k, tgt in fwds.items():
                if k not in self.pkg_forwards:
                    self.pkg_forwards[k] = tgt

    def resolve_shard_alias(self, tok: str) -> str | None:
        return self.shard_alias.get(tok.strip().lower())


# ---------------------------------------------------------------------------
# iOS framework / library extraction (mirrors `scripts/build_ios_staticlibs.sh`)
# ---------------------------------------------------------------------------


def collect_ios_link_deps(repo_root: Path, core_pkg: str = "port-runner") -> tuple[list[str], list[str]]:
    pkgs_root = repo_root / "blood" / "packages"
    if not (pkgs_root / core_pkg / "package.blood").is_file():
        return ([], [])

    pkgs: dict[str, dict[str, Any]] = {}
    dir_to_name: dict[str, str] = {}
    for mf in sorted(pkgs_root.glob("*/package.blood")):
        if mf.parent.is_symlink():
            continue
        raw = strip_blood_line_comments(mf.read_text(encoding="utf-8", errors="ignore"))
        nm_m = re.search(r'^\s*name:\s*"([^"]+)"', raw, re.M)
        if not nm_m:
            continue
        pkg_name = nm_m.group(1)
        deps: list[str] = []
        dm = re.search(r"^\s*deps:\s*\[", raw, re.M)
        if dm:
            end = raw.find("]", dm.end())
            # Match balanced brackets.
            depth = 1
            idx = dm.end()
            while idx < len(raw) and depth > 0:
                if raw[idx] == "[":
                    depth += 1
                elif raw[idx] == "]":
                    depth -= 1
                idx += 1
            end = idx - 1
            deps = re.findall(r'name:\s*"([^"]+)"', raw[dm.end() : end])
        fws: list[str] = []
        libs: list[str] = []
        for lk in ("common", "macos"):
            for lm in re.finditer(rf"\b{lk}\s*:\s*Link\s*\{{", raw):
                depth = 1
                idx = lm.end()
                while idx < len(raw) and depth > 0:
                    if raw[idx] == "{":
                        depth += 1
                    elif raw[idx] == "}":
                        depth -= 1
                    idx += 1
                body = raw[lm.end() : idx - 1]
                for fm in re.finditer(r"\bframeworks\s*:\s*\[(.*?)\]", body, re.S):
                    fws.extend(re.findall(r'"([^"]+)"', fm.group(1)))
                for lbm in re.finditer(r"\blibs\s*:\s*\[(.*?)\]", body, re.S):
                    libs.extend(re.findall(r'"([^"]+)"', lbm.group(1)))
        pkgs[pkg_name] = {"deps": deps, "fw": fws, "libs": libs}
        dir_to_name[mf.parent.name] = pkg_name

    root_name = dir_to_name.get(core_pkg, core_pkg)
    seen: set[str] = set()
    stack = [root_name]
    all_fw: set[str] = set()
    all_libs: set[str] = set()
    while stack:
        cur = stack.pop()
        if cur in seen or cur not in pkgs:
            continue
        seen.add(cur)
        info = pkgs[cur]
        for fw in info["fw"]:
            if fw not in MACOS_ONLY_FRAMEWORKS:
                all_fw.add(fw)
        for lb in info["libs"]:
            if lb not in SHARD_LIBS and lb not in MACOS_ONLY_LIBS:
                all_libs.add(lb)
        stack.extend(info["deps"])

    if core_pkg == "port-runner":
        all_fw.add("UIKit")
        all_fw.add("AVFAudio")

    ordered_fw = [fw for fw in PREFERRED_FW_ORDER if fw in all_fw]
    ordered_fw.extend(sorted(all_fw - set(ordered_fw)))
    ordered_libs = [lb for lb in PREFERRED_LIB_ORDER if lb in all_libs]
    ordered_libs.extend(sorted(all_libs - set(ordered_libs)))
    return (ordered_fw, ordered_libs)


# ---------------------------------------------------------------------------
# Game directory scanner & closure planner
# ---------------------------------------------------------------------------


def discover_primary_exe(game_dir: Path) -> str | None:
    best: tuple[int, str] | None = None
    fallback: str | None = None
    for entry in sorted(game_dir.iterdir(), key=lambda p: p.name):
        if entry.is_symlink() or not entry.is_file():
            continue
        low = entry.name.lower()
        if not low.endswith(".exe"):
            continue
        if fallback is None:
            fallback = entry.name
        if low.startswith(AUXILIARY_EXE_PREFIXES) or low in AUXILIARY_EXE_EXACT:
            continue
        sz = entry.stat().st_size
        if best is None or sz > best[0]:
            best = (sz, entry.name)
    return best[1] if best is not None else fallback


def assign_exact_shards(
    leaves: list[str],
    catalog: ExportCatalog,
    max_per_shard: int = DEFAULT_MAX_LEAVES_PER_SHARD,
) -> list[dict[str, Any]]:
    ordered = sorted(leaves, key=lambda p: catalog.leaf_order.get(p, (999, 999)))
    chunks: list[list[str]] = []
    cur: list[str] = []
    for i, leaf in enumerate(ordered):
        # Keep `win32-rpcrt4-core` paired with `win32-rpcrt4-b` inside the same
        # shard so `initialize_ndr_exports` registration order is preserved.
        if (
            len(cur) == max_per_shard - 1
            and leaf == "win32-rpcrt4-core"
            and i + 1 < len(ordered)
            and ordered[i + 1] == "win32-rpcrt4-b"
            and cur
        ):
            chunks.append(cur)
            cur = []
        cur.append(leaf)
        if len(cur) >= max_per_shard:
            chunks.append(cur)
            cur = []
    if cur:
        chunks.append(cur)

    all_slots = catalog.shard_spec["shards"]
    if len(chunks) > len(all_slots):
        raise RuntimeError(
            f"exact profile produced {len(chunks)} chunks exceeding {len(all_slots)} available shard slots"
        )
    out: list[dict[str, Any]] = []
    for idx, ch in enumerate(chunks):
        slot = all_slots[idx]
        out.append({
            "slot_id": slot["id"],
            "slot_prefix": slot["rt_prefix"],
            "package": slot["package"],
            "namespace": slot["namespace"],
            "leaves": ch,
        })
    return out


def plan_game_shards(
    game_dir: Path,
    repo_root: Path,
    shards_manifest_path: Path,
    manifest_path: Path | None = None,
    exe_override: str | None = None,
    all_pes: bool = False,
    profile: str = "domain",
    extra_dlls: list[str] | None = None,
    extra_shards: list[str] | None = None,
    dll_shard_map: dict[str, list[str]] | None = None,
    max_leaves_per_shard: int = DEFAULT_MAX_LEAVES_PER_SHARD,
) -> tuple[dict[str, Any], ExportCatalog]:
    if not game_dir.is_dir():
        raise FileNotFoundError(f"game directory not found: {game_dir}")
    if profile not in ("domain", "exact"):
        raise ValueError(f"invalid profile '{profile}' (expected domain or exact)")
    if max_leaves_per_shard < 1 or max_leaves_per_shard > 63:
        raise ValueError(f"invalid --max-leaves-per-shard {max_leaves_per_shard} (expected 1..63)")

    manifest: dict[str, Any] = {}
    if manifest_path is not None:
        manifest = tomllib.loads(manifest_path.read_text(encoding="utf-8"))

    canon = Canonicalizer(repo_root)
    routing = RoutingTable(canon, manifest)
    shard_spec = json.loads(shards_manifest_path.read_text(encoding="utf-8"))
    catalog = ExportCatalog(repo_root, shard_spec, canon)

    # Index non-symlink files in `game_dir` by `(rel_dir, lower_name)` (skipping symlink dirs).
    file_index: dict[tuple[str, str], str] = {}
    skipped_symlinks: set[str] = set()
    skipped_x86_pes: set[str] = set()
    all_pe_candidates: list[str] = []

    for dirpath, dirnames, filenames in os.walk(game_dir, followlinks=False):
        rel_dir_raw = os.path.relpath(dirpath, game_dir)
        rel_dir = "" if rel_dir_raw == "." else rel_dir_raw.replace("\\", "/")
        keep_dirs: list[str] = []
        for dn in sorted(dirnames):
            full_d = Path(dirpath) / dn
            rel_d = f"{rel_dir}/{dn}" if rel_dir else dn
            if full_d.is_symlink():
                skipped_symlinks.add(rel_d)
                continue
            keep_dirs.append(dn)
        dirnames[:] = keep_dirs
        for fn in sorted(filenames):
            full_f = Path(dirpath) / fn
            rel_f = f"{rel_dir}/{fn}" if rel_dir else fn
            if full_f.is_symlink():
                if fn.lower().endswith(PE_SCAN_EXTS):
                    skipped_symlinks.add(rel_f)
                continue
            low = fn.lower()
            file_index.setdefault((rel_dir, low), rel_f)
            if low.endswith(PE_SCAN_EXTS):
                all_pe_candidates.append(rel_f)

    def lookup_neighbor(requester_rel: str, dll_name: str) -> str | None:
        norm = normalize_dll_name(dll_name)
        rdir = requester_rel.rsplit("/", 1)[0] if "/" in requester_rel else ""
        if (rdir, norm) in file_index:
            return file_index[(rdir, norm)]
        return file_index.get(("", norm))

    parsed_cache: dict[str, ParsedPe | None] = {}

    def load_guest_pe(rel: str) -> ParsedPe | None:
        if rel in parsed_cache:
            return parsed_cache[rel]
        status, pe = parse_pe32plus(game_dir / rel)
        if status == "wrong_arch":
            skipped_x86_pes.add(rel)
            parsed_cache[rel] = None
            return None
        parsed_cache[rel] = pe
        return pe

    root_exe_rel: str | None = None
    if exe_override:
        cand = exe_override.replace("\\", "/").lstrip("/")
        root_exe_rel = cand if (game_dir / cand).is_file() and not (game_dir / cand).is_symlink() else lookup_neighbor("", cand)
        if not root_exe_rel:
            raise FileNotFoundError(f"root executable '{exe_override}' not found in {game_dir}")
    else:
        app_sec = manifest.get("app") if isinstance(manifest.get("app"), dict) else {}
        m_exe = app_sec.get("exe") or manifest.get("exe")
        if isinstance(m_exe, str) and m_exe.strip():
            cand = m_exe.strip().replace("\\", "/").lstrip("/")
            root_exe_rel = cand if (game_dir / cand).is_file() and not (game_dir / cand).is_symlink() else lookup_neighbor("", cand)
        if root_exe_rel is None:
            found = discover_primary_exe(game_dir)
            root_exe_rel = found

    queue: list[str] = []
    if all_pes:
        for rel in all_pe_candidates:
            base = rel.rsplit("/", 1)[-1]
            if base.lower().endswith(".dll") and (
                routing.is_builtin_override(base) or routing.is_disabled(base)
            ):
                continue
            queue.append(rel)
    else:
        if not root_exe_rel:
            raise FileNotFoundError(f"no .exe found in {game_dir}; pass --exe, --manifest, or --all-pes")
        queue.append(root_exe_rel)

    visited_pes: set[str] = set()
    guest_pes: list[str] = []
    raw_builtin_imports: set[tuple[str, str]] = set()  # (raw_or_norm_dll, sym)
    shipped_import_requests: list[tuple[str, str]] = []  # (rel_pe, sym) for forwarder tracing

    while queue:
        rel = queue.pop(0)
        if rel in visited_pes:
            continue
        visited_pes.add(rel)
        pe = load_guest_pe(rel)
        if pe is None:
            continue
        guest_pes.append(rel)
        for imp_dll, syms in pe.imports:
            norm = normalize_dll_name(imp_dll)
            is_api = norm.startswith(("api-ms-win-", "ext-ms-win-"))
            shipped: str | None = None
            if not is_api and not routing.is_builtin_override(norm) and not routing.is_disabled(norm):
                shipped = lookup_neighbor(rel, norm)
            if shipped is not None and load_guest_pe(shipped) is not None:
                if shipped not in visited_pes:
                    queue.append(shipped)
                for sym in syms:
                    shipped_import_requests.append((shipped, sym))
            else:
                for sym in syms:
                    raw_builtin_imports.add((norm, sym))

    # Trace export forwarders on shipped guest DLLs that bounce back into builtins.
    for shipped_rel, sym in shipped_import_requests:
        cur_rel = shipped_rel
        cur_sym = sym
        seen_hop: set[tuple[str, str]] = set()
        for _ in range(FORWARDER_LIMIT):
            if (cur_rel, cur_sym) in seen_hop:
                break
            seen_hop.add((cur_rel, cur_sym))
            pe = parsed_cache.get(cur_rel)
            if pe is None:
                break
            if cur_sym.startswith("#") and cur_sym[1:].isdigit():
                oid = int(cur_sym[1:])
                if oid not in pe.exports_by_ord:
                    break
                fwd = pe.exports_by_ord[oid]
            else:
                if cur_sym not in pe.exports_by_name:
                    break
                fwd = pe.exports_by_name[cur_sym]
            if not fwd:
                break
            parsed_fwd = parse_forwarder(fwd)
            if parsed_fwd is None:
                break
            tgt_dll, tgt_sym = parsed_fwd
            tnorm = normalize_dll_name(tgt_dll)
            if not tnorm.startswith(("api-ms-win-", "ext-ms-win-")) and not routing.is_builtin_override(tnorm) and not routing.is_disabled(tnorm):
                nxt = lookup_neighbor(cur_rel, tnorm)
                if nxt is not None and load_guest_pe(nxt) is not None:
                    cur_rel, cur_sym = nxt, tgt_sym
                    continue
            raw_builtin_imports.add((tnorm, tgt_sym))
            break

    # Collect `[runtime] extra_dlls` / `extra_shards` + CLI overrides.
    rt_sec = manifest.get("runtime") if isinstance(manifest.get("runtime"), dict) else {}
    all_extra_dlls: list[str] = []
    if isinstance(rt_sec.get("extra_dlls"), list):
        all_extra_dlls.extend(str(x).strip() for x in rt_sec["extra_dlls"] if str(x).strip())
    if extra_dlls:
        all_extra_dlls.extend(x.strip() for x in extra_dlls if x.strip())

    all_extra_shards_raw: list[str] = []
    if isinstance(rt_sec.get("extra_shards"), list):
        all_extra_shards_raw.extend(str(x).strip() for x in rt_sec["extra_shards"] if str(x).strip())
    if extra_shards:
        all_extra_shards_raw.extend(x.strip() for x in extra_shards if x.strip())

    # Expand canonical DLLs + static forward targets so `index_win32_packages` only
    # inspects packages touching relevant DLLs.
    wanted_dlls: set[str] = set()
    builtin_dlls: set[str] = set()
    for norm_dll, sym in raw_builtin_imports:
        cd = routing.resolve_target_dll(norm_dll)
        builtin_dlls.add(cd)
        wanted_dlls.add(norm_dll)
        wanted_dlls.add(cd)
        for src_d in (norm_dll, cd):
            if (src_d, sym) in catalog.ver_forwards:
                wanted_dlls.add(catalog.ver_forwards[(src_d, sym)][0])
            if (src_d, sym) in catalog.supp_forwards:
                wanted_dlls.add(catalog.supp_forwards[(src_d, sym)][0])
        cf = canon.crt_forward_provider(cd, sym)
        if cf:
            wanted_dlls.add(cf)
        df = canon.d3dx_forward_provider(cd, sym)
        if df:
            wanted_dlls.add(df)
    if "kernel32.dll" in wanted_dlls:
        wanted_dlls.add("kernelbase.dll")
        wanted_dlls.add("ntdll.dll")
    if "kernelbase.dll" in wanted_dlls:
        wanted_dlls.add("kernel32.dll")
        wanted_dlls.add("ntdll.dll")
    if "advapi32.dll" in wanted_dlls:
        wanted_dlls.add("sechost.dll")
    if "ole32.dll" in wanted_dlls:
        wanted_dlls.add("combase.dll")
    for ed in all_extra_dlls:
        ecd = routing.resolve_target_dll(ed)
        builtin_dlls.add(ecd)
        wanted_dlls.add(normalize_dll_name(ed))
        wanted_dlls.add(ecd)

    catalog.index_win32_packages(wanted_dlls)

    # Resolve every builtin `(dll, sym)` pair to an owning package or `unresolved`.
    resolved_all_pkgs: set[str] = set()
    resolved_sharded_leaves: set[str] = set()
    resolved_direct_w25: set[str] = set()
    resolved_shards_extra: set[str] = set()
    unresolved: set[str] = set()
    norm_dll_shard_map: dict[str, list[str]] = {}
    if dll_shard_map:
        for dk, sv in dll_shard_map.items():
            norm_dll_shard_map[routing.resolve_target_dll(dk)] = list(sv)

    def resolve_builtin(norm_dll: str, sym: str) -> None:
        cur_nd = norm_dll
        cur_cd = routing.resolve_target_dll(norm_dll)
        cur_sym = sym
        seen: set[tuple[str, str]] = set()
        for _ in range(FORWARDER_LIMIT):
            if (cur_cd, cur_sym) in seen:
                break
            seen.add((cur_cd, cur_sym))
            owner = (
                catalog.export_owner.get((cur_cd, cur_sym))
                or catalog.export_owner.get((cur_nd, cur_sym))
                or catalog.export_owner_ci.get((cur_cd, cur_sym.lower()))
            )
            if owner is None and cur_sym.startswith("#"):
                mapped = catalog.ordinal_to_sym.get((cur_cd, cur_sym)) or catalog.ordinal_to_sym.get((cur_nd, cur_sym))
                if mapped:
                    owner = (
                        catalog.export_owner.get((cur_cd, mapped))
                        or catalog.export_owner.get((cur_nd, mapped))
                        or catalog.export_owner_ci.get((cur_cd, mapped.lower()))
                    )
            if owner is not None:
                resolved_all_pkgs.add(owner)
                if owner in catalog.sharded_pkg_to_shard:
                    resolved_sharded_leaves.add(owner)
                elif owner in catalog.direct_w25_pkgs:
                    resolved_direct_w25.add(owner)
                # Follow package-level forwards too so target shard is retained.
                if (cur_cd, cur_sym) in catalog.pkg_forwards:
                    cur_cd, cur_sym = catalog.pkg_forwards[(cur_cd, cur_sym)]
                    cur_nd = cur_cd
                    continue
                return

            # Versioned forwards (`blood/data/versioned_forwards.tsv`)
            fwd = catalog.ver_forwards.get((cur_nd, cur_sym)) or catalog.ver_forwards.get((cur_cd, cur_sym))
            if fwd is not None:
                cur_cd, cur_sym = fwd
                cur_nd = cur_cd
                builtin_dlls.add(cur_cd)
                continue

            # CRT / D3DX forwards
            cf = canon.crt_forward_provider(cur_cd, cur_sym)
            if cf is not None:
                cur_cd = cf
                cur_nd = cf
                builtin_dlls.add(cur_cd)
                continue
            df = canon.d3dx_forward_provider(cur_cd, cur_sym)
            if df is not None:
                cur_cd = df
                cur_nd = df
                builtin_dlls.add(cur_cd)
                continue

            # Supplement export forwards (`db/wine12_exports.tsv`)
            sf = catalog.supp_forwards.get((cur_nd, cur_sym)) or catalog.supp_forwards.get((cur_cd, cur_sym))
            if sf is not None:
                cur_cd, cur_sym = sf
                cur_nd = cur_cd
                builtin_dlls.add(cur_cd)
                continue

            # Known APIs in `db/win32_apis.tsv` or explicit supplement stubs
            if (
                (cur_cd, cur_sym) in catalog.known_apis
                or (cur_cd, cur_sym.lower()) in catalog.known_apis
                or (cur_cd, cur_sym) in catalog.known_api_ordinals
                or (cur_nd, cur_sym) in catalog.supp_stubs
                or (cur_cd, cur_sym) in catalog.supp_stubs
            ):
                return

            # Optional explicit `dll -> shard` fallback map
            if cur_cd in norm_dll_shard_map:
                for tok in norm_dll_shard_map[cur_cd]:
                    pfx = catalog.resolve_shard_alias(tok)
                    if pfx:
                        resolved_shards_extra.add(pfx)
                return
            break

        if not routing.is_disabled(norm_dll):
            unresolved.add(f"{routing.resolve_target_dll(norm_dll)}!{sym}")

    # Deduplicate by `(canonical_dll, sym)` when counting and resolving.
    canon_imports: dict[tuple[str, str], str] = {}
    for nd, sym in sorted(raw_builtin_imports):
        cd = routing.resolve_target_dll(nd)
        canon_imports.setdefault((cd, sym), nd)
    for (cd, sym), nd in canon_imports.items():
        resolve_builtin(nd, sym)

    # Apply `[runtime] extra_dlls` and CLI `--extra-dll` conservatively (whole DLL).
    for ed in all_extra_dlls:
        ecd = routing.resolve_target_dll(ed)
        builtin_dlls.add(ecd)
        matched_any = False
        for pkg in sorted(catalog.dll_to_pkgs.get(ecd, ())):
            matched_any = True
            resolved_all_pkgs.add(pkg)
            if pkg in catalog.sharded_pkg_to_shard:
                resolved_sharded_leaves.add(pkg)
            elif pkg in catalog.direct_w25_pkgs:
                resolved_direct_w25.add(pkg)
        if ecd in norm_dll_shard_map:
            matched_any = True
            for tok in norm_dll_shard_map[ecd]:
                pfx = catalog.resolve_shard_alias(tok)
                if pfx:
                    resolved_shards_extra.add(pfx)
        if not matched_any:
            unresolved.add(f"{ecd}!*")

    # Apply `[runtime] extra_shards` and CLI `--extra-shard`.
    for tok in all_extra_shards_raw:
        pfx = catalog.resolve_shard_alias(tok)
        if pfx is None:
            raise ValueError(f"unknown extra shard '{tok}'")
        resolved_shards_extra.add(pfx)

    domain_shards_set = {catalog.sharded_pkg_to_shard[p] for p in resolved_sharded_leaves} | resolved_shards_extra
    all_prefixes = [s["rt_prefix"] for s in shard_spec["shards"]]
    domain_shards = sorted(domain_shards_set)

    # In `exact` mode, `extra_shards` pull all their constituent leaves into the
    # bespoke shard pack so `--emit-exact-dir` actually bundles them.
    exact_leaves = set(resolved_sharded_leaves)
    if profile == "exact":
        for pfx in resolved_shards_extra:
            for leaf in catalog.shard_by_prefix[pfx]["packages"]:
                exact_leaves.add(leaf["pkg"])
        exact_shards = assign_exact_shards(sorted(exact_leaves), catalog, max_leaves_per_shard)
        selected_shards = [es["slot_prefix"] for es in exact_shards]
        selected_set = set(selected_shards)
    else:
        exact_shards = []
        selected_shards = domain_shards
        selected_set = set(selected_shards)

    stub_shards = [pfx for pfx in all_prefixes if pfx not in selected_set]
    shard_packages = [catalog.shard_by_prefix[pfx]["package"] for pfx in selected_shards]
    ios_frameworks, ios_libs = collect_ios_link_deps(repo_root)

    plan: dict[str, Any] = {
        "schema_version": 1,
        "profile": profile,
        "mode": "all_pes" if all_pes else "transitive",
        "game_dir": str(game_dir),
        "root_exe": root_exe_rel,
        "guest_pes": sorted(p.lower() for p in guest_pes),
        "skipped_x86_pes": sorted(skipped_x86_pes),
        "skipped_symlinks": sorted(skipped_symlinks),
        "import_count": len(canon_imports),
        "dlls": sorted(builtin_dlls),
        "packages": sorted(exact_leaves if profile == "exact" else resolved_sharded_leaves),
        "all_packages": sorted(resolved_all_pkgs),
        "shards": selected_shards,
        "shard_packages": shard_packages,
        "stub_shards": stub_shards,
        "domain_shards": domain_shards,
        "direct_w2_w5": sorted(resolved_direct_w25),
        "unresolved": sorted(unresolved),
        "ios_frameworks": ios_frameworks,
        "ios_libs": ios_libs,
    }
    if profile == "exact":
        plan["exact_shards"] = exact_shards
    return plan, catalog


# ---------------------------------------------------------------------------
# Option 2 bespoke shard emitter (reuses `tools/gen_win32_shards.py` renderers)
# ---------------------------------------------------------------------------


def _load_shard_generator(repo_root: Path) -> Any:
    gen_path = repo_root / "tools" / "gen_win32_shards.py"
    if not gen_path.is_file():
        raise FileNotFoundError(f"shard generator not found: {gen_path}")
    spec = importlib.util.spec_from_file_location("_aspf_gen_win32_shards", gen_path)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"failed to load {gen_path}")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


def emit_exact_shards(out_dir: Path, plan: dict[str, Any], catalog: ExportCatalog, repo_root: Path) -> None:
    gen = _load_shard_generator(repo_root)
    out_dir.mkdir(parents=True, exist_ok=True)
    exact_shards: list[dict[str, Any]] = plan.get("exact_shards", [])
    banner_old = "// GENERATED by tools/gen_win32_shards.py from blood/data/win32_shards.json.\n// Do not edit manually; re-run `python3 tools/gen_win32_shards.py`."
    banner_new = "// GENERATED by tools/plan_game_shards.py --emit-exact-dir (bespoke exact shard).\n// Overlay into a shadow workspace; do not overwrite tracked domain shards."

    for es in exact_shards:
        pfx = es["slot_prefix"]
        slot = catalog.shard_by_prefix[pfx]
        leaf_dicts = [catalog.leaf_meta[lp] for lp in es["leaves"]]
        bespoke = {
            "id": slot["id"],
            "domain": slot["domain"],
            "package": slot["package"],
            "namespace": slot["namespace"],
            "rt_prefix": pfx,
            "description": f"Bespoke exact shard slot {slot['id']} ({pfx}): {len(leaf_dicts)} leaf package(s)",
            "pkg_count": len(leaf_dicts),
            "eager_data_pkgs": [p["pkg"] for p in leaf_dicts if p["eager_data"]],
            "atomic_pkgs": [p["pkg"] for p in leaf_dicts if p["uses_atomic"]],
            "extra_deps": sorted({d for p in leaf_dicts for d in p.get("extra_deps", [])}),
            "packages": leaf_dicts,
        }
        sdir = out_dir / bespoke["package"]
        sdir.mkdir(parents=True, exist_ok=True)
        rendered = {
            "package.blood": gen.render_package_blood(bespoke).replace(banner_old, banner_new),
            "lib.blood": gen.render_lib_blood(catalog.shard_spec, bespoke).replace(banner_old, banner_new),
            "register.blood": gen.render_register_blood(bespoke).replace(banner_old, banner_new),
            "dispatch.blood": gen.render_dispatch_blood(bespoke).replace(banner_old, banner_new),
            "host_bridge.blood": gen.render_host_bridge_stub(bespoke),
        }
        for fname, content in rendered.items():
            gen.check_limits(f"{bespoke['package']}/{fname}", content)
            (sdir / fname).write_text(content, encoding="utf-8")

    (out_dir / "required_shards.json").write_text(json.dumps(plan, indent=2) + "\n", encoding="utf-8")
    readme = [
        "Bespoke exact Win32 shard packages generated by tools/plan_game_shards.py.",
        "",
        f"Active slots ({len(exact_shards)}/19): {', '.join(plan['shards']) or '(none)'}",
        f"Stubbed slots ({len(plan['stub_shards'])}/19): {', '.join(plan['stub_shards'])}",
        f"Sharded leaves ({len(plan['packages'])}): {', '.join(plan['packages']) or '(none)'}",
        "",
        "Build into a runner without modifying tracked repo shard packages by",
        "copying these win32-shard-* directories into an APFS-CoW shadow copy of",
        "`blood/packages/` and running:",
        "  scripts/build_port_runner.sh --shards-spec required_shards.json --release -o port-runner",
        "",
    ]
    (out_dir / "README.txt").write_text("\n".join(readme), encoding="utf-8")


# ---------------------------------------------------------------------------
# CLI entrypoint
# ---------------------------------------------------------------------------


def format_summary(plan: dict[str, Any]) -> str:
    total_shards = len(plan["shards"]) + len(plan["stub_shards"])
    shards_csv = ",".join(plan["shards"]) if plan["shards"] else "(none)"
    dom_csv = ",".join(plan["domain_shards"]) if plan["domain_shards"] else "(none)"
    lines = [
        f"Shard prune plan ({plan['profile']}, mode={plan['mode']}):",
        f"  Game dir     : {plan['game_dir']}",
        f"  Root EXE     : {plan['root_exe'] or '(all PEs)'}",
        f"  Guest PEs    : {len(plan['guest_pes'])} x64 (skipped x86={len(plan['skipped_x86_pes'])}, symlinks={len(plan['skipped_symlinks'])})",
        f"  Imports      : {plan['import_count']} across {len(plan['dlls'])} canonical builtin DLL(s)",
        f"  Shards       : {len(plan['shards'])}/{total_shards} [{shards_csv}]",
    ]
    if plan["profile"] == "exact":
        lines.append(f"  Domain equiv : {len(plan['domain_shards'])}/{total_shards} [{dom_csv}]")
    lines.extend([
        f"  Sharded pkgs : {len(plan['packages'])} ({', '.join(plan['packages']) or 'none'})",
        f"  Direct W2-W5 : {len(plan['direct_w2_w5'])} ({', '.join(plan['direct_w2_w5']) or 'none'})",
        f"  Unresolved   : {len(plan['unresolved'])}",
        f"  iOS link     : {len(plan['ios_frameworks'])} framework(s), {len(plan['ios_libs'])} lib(s)",
    ])
    return "\n".join(lines)


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Plan required Win32 domain/exact staticlib shards for a game.")
    parser.add_argument("--game-dir", required=True, help="Path to game directory containing PE32+ binaries")
    parser.add_argument("--manifest", help="Optional path to game.toml manifest")
    parser.add_argument("--exe", help="Optional root executable filename relative to --game-dir")
    parser.add_argument("--all-pes", action="store_true", help="Scan all non-overridden x64 PEs in --game-dir")
    parser.add_argument("--profile", choices=("domain", "exact"), default="domain", help="Shard profile (default: domain)")
    parser.add_argument("--extra-dll", action="append", default=[], help="Extra dynamically-loaded DLL (repeatable)")
    parser.add_argument("--extra-shard", action="append", default=[], help="Extra required shard prefix/name (repeatable)")
    parser.add_argument("--dll-shard-map", help="Optional JSON file mapping dll -> shard prefix or list of prefixes")
    parser.add_argument("--shards-manifest", help="Override path to blood/data/win32_shards.json")
    parser.add_argument("--repo", help="Repository root (default: auto-detected from script location)")
    parser.add_argument("--out", help="Write required_shards.json to this path")
    parser.add_argument("--emit-exact-dir", help="Emit 1..M bespoke exact win32-shard-<slot>/ packages into this dir")
    parser.add_argument(
        "--max-leaves-per-shard",
        type=int,
        default=DEFAULT_MAX_LEAVES_PER_SHARD,
        help=f"Maximum leaf packages per bespoke exact shard (default: {DEFAULT_MAX_LEAVES_PER_SHARD})",
    )
    parser.add_argument("--json", action="store_true", help="Print required_shards.json to stdout")
    args = parser.parse_args(argv)

    repo_root = Path(args.repo).resolve() if args.repo else Path(__file__).resolve().parent.parent
    shards_manifest = Path(args.shards_manifest).resolve() if args.shards_manifest else (repo_root / "blood" / "data" / "win32_shards.json")
    if not shards_manifest.is_file():
        print(f"error: shards manifest not found: {shards_manifest}", file=sys.stderr)
        return 1

    dll_shard_map: dict[str, list[str]] | None = None
    if args.dll_shard_map:
        raw_map = json.loads(Path(args.dll_shard_map).read_text(encoding="utf-8"))
        if not isinstance(raw_map, dict):
            print("error: --dll-shard-map must be a JSON object", file=sys.stderr)
            return 2
        dll_shard_map = {}
        for k, v in raw_map.items():
            if isinstance(v, list):
                dll_shard_map[str(k)] = [str(x) for x in v]
            else:
                dll_shard_map[str(k)] = [str(v)]

    profile = "exact" if args.emit_exact_dir else args.profile
    plan, catalog = plan_game_shards(
        game_dir=Path(args.game_dir).resolve(),
        repo_root=repo_root,
        shards_manifest_path=shards_manifest,
        manifest_path=Path(args.manifest).resolve() if args.manifest else None,
        exe_override=args.exe,
        all_pes=args.all_pes,
        profile=profile,
        extra_dlls=args.extra_dll,
        extra_shards=args.extra_shard,
        dll_shard_map=dll_shard_map,
        max_leaves_per_shard=args.max_leaves_per_shard,
    )

    if args.out:
        out_p = Path(args.out)
        out_p.parent.mkdir(parents=True, exist_ok=True)
        out_p.write_text(json.dumps(plan, indent=2) + "\n", encoding="utf-8")

    if args.emit_exact_dir:
        emit_exact_shards(Path(args.emit_exact_dir), plan, catalog, repo_root)

    if args.json:
        print(json.dumps(plan, indent=2))
    else:
        print(format_summary(plan))
        if args.out:
            print(f"  Wrote        : {args.out}")
        if args.emit_exact_dir:
            print(f"  Exact shards : {args.emit_exact_dir} ({len(plan.get('exact_shards', []))} package(s))")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
