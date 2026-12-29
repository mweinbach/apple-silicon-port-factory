"""Append Blood 0.0.26 toolchain and workspace package notices without host paths."""

from __future__ import annotations

import os
from pathlib import Path
import re
import subprocess

SPDX_LGPL_RE = re.compile(r"^\s*//+\s*SPDX-License-Identifier:\s*LGPL-2\.1-or-later\s*$")
NOTICE_PREFIXES = ("LICENSE", "LICENCE", "COPYING", "NOTICE", "COPYRIGHT")


def _detect_blood_version() -> str:
    blood = os.environ.get("BLOOD", "blood")
    try:
        out = subprocess.check_output([blood, "--version"], text=True, stderr=subprocess.DEVNULL)
        first = out.splitlines()[0].strip() if out.splitlines() else ""
        if first and "/" not in first and "\\" not in first:
            return first
    except (OSError, subprocess.SubprocessError):
        pass
    return "blood 0.0.26"


def _scan_blood_packages(packages_root: Path) -> tuple[int, int, int, dict[str, list[str]]]:
    pkg_count = 0
    win32_pkg_count = 0
    lgpl_file_count = 0
    notices: dict[str, list[str]] = {}

    if not packages_root.is_dir():
        return pkg_count, win32_pkg_count, lgpl_file_count, notices

    repo_root = packages_root.parent.parent
    for pkg_dir in sorted(p for p in packages_root.iterdir() if p.is_dir() and p.name != ".blood"):
        if not (pkg_dir / "package.blood").is_file():
            continue
        pkg_count += 1
        if pkg_dir.name.startswith("win32-"):
            win32_pkg_count += 1
        for root, dirs, files in os.walk(pkg_dir):
            dirs[:] = sorted(d for d in dirs if d != ".blood")
            for name in sorted(files):
                fp = Path(root) / name
                if fp.is_symlink():
                    continue
                upper = name.upper()
                if upper.startswith(NOTICE_PREFIXES):
                    text = fp.read_text(encoding="utf-8", errors="replace").strip()
                    if text:
                        rel = fp.relative_to(repo_root).as_posix()
                        notices.setdefault(text, []).append(rel)
                    continue
                if not name.endswith((".blood", ".c", ".h", ".m", ".mm", ".S", ".swift")):
                    continue
                try:
                    with fp.open("r", encoding="utf-8", errors="ignore") as fh:
                        for _ in range(20):
                            line = fh.readline()
                            if not line:
                                break
                            if SPDX_LGPL_RE.match(line):
                                lgpl_file_count += 1
                                break
                except OSError:
                    continue

    return pkg_count, win32_pkg_count, lgpl_file_count, notices


def append_notices(output: Path, targets: list[str]) -> None:
    """Append the Blood 0.0.26 and ``blood/packages/`` notice summary to ``output``."""
    repo_root = Path(__file__).resolve().parent.parent
    packages_root = repo_root / "blood" / "packages"
    toolchain = _detect_blood_version()
    pkg_count, win32_pkg_count, lgpl_file_count, notices = _scan_blood_packages(packages_root)
    target_list = ", ".join(targets) if targets else "macos"

    with Path(output).open("a", encoding="utf-8") as stream:
        print("\n## Blood 0.0.26 toolchain and workspace package notices", file=stream)
        print("", file=stream)
        print(f"- Toolchain: `{toolchain}` (https://github.com/anomalyco/blood)", file=stream)
        print(f"- Targets: {target_list}", file=stream)
        print(
            f"- Workspace packages under `blood/packages/`: {pkg_count} total "
            f"({win32_pkg_count} `win32-*` packages; {lgpl_file_count} source file(s) "
            f"carrying `SPDX-License-Identifier: LGPL-2.1-or-later`, plus the Wine-derived "
            f"forward tables in `blood/packages/port-manifest/`).",
            file=stream,
        )
        print(
            "- Full license texts ship alongside this file in `LICENSE-LGPL-2.1`, "
            "`LICENSE-MIT`, and `LICENSE-APACHE`. Upstream third-party attributions "
            "(including Wine, ReactOS, and archived `legacy-rust` provenance) are "
            "summarized in `THIRD_PARTY_NOTICES.md` above.",
            file=stream,
        )
        for text, labels in notices.items():
            print("\n" + "\n".join(f"- `{label}`" for label in labels), file=stream)
            print("\n~~~~\n" + text + "\n~~~~", file=stream)
