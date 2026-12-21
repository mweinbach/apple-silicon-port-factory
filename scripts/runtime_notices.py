"""Collect the locked Cargo package notices for distribution without host paths."""
import json
from pathlib import Path
import subprocess
import sys


def append_notices(output, targets):
    packages = {}
    for target in targets:
        triple = "aarch64-apple-" + ("darwin" if target == "macos" else target)
        metadata = json.loads(subprocess.check_output([
            "cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", triple
        ]))
        for package in metadata["packages"]:
            if package["source"]:
                packages[package["id"]] = package

    texts = {}
    for package in sorted(packages.values(), key=lambda p: (p["name"], p["version"])):
        root = Path(package["manifest_path"]).parent
        label = f'{package["name"]} {package["version"]} ({package["license"]})'
        notices = [p for p in sorted(root.iterdir()) if p.is_file() and
                   p.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "COPYRIGHT"))]
        if notices:
            for notice in notices:
                texts.setdefault(notice.read_text().strip(), []).append(f"{label} — {notice.name}")
        elif package["repository"] == "https://github.com/madsmtm/objc2":
            texts.setdefault("Copyright 2026 Mads Marquart. See LICENSE-MIT.", []).append(label)
        elif package["name"] == "iced-x86":
            texts.setdefault("Copyright (C) 2018-present iced project and contributors. See LICENSE-MIT.", []).append(label)
        elif "Apache-2.0" in (package["license"] or "").split(" OR "):
            texts.setdefault("See LICENSE-APACHE.", []).append(label)
        else:
            sys.exit(f"Review missing license text for {label}")

    with output.open("a") as stream:
        print("\n## Locked Cargo dependencies (including build tools and optional packages)", file=stream)
        for text, labels in texts.items():
            print("\n" + "\n".join("- " + label for label in labels), file=stream)
            print("\n~~~~\n" + text + "\n~~~~", file=stream)
