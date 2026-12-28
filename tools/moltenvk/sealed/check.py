"""Check the linked driver, including its Objective-C library call sites."""

import argparse
import hashlib
import json
import re
import subprocess
from pathlib import Path


def library_selectors(driver):
    # Even __objc_selrefs includes unused Metal protocol methods. Check the
    # linked arm64 sends, with a positive binary-load control for this toolchain.
    code = subprocess.check_output(["xcrun", "otool", "-tvV", driver])
    calls = re.findall(rb'objc_msgSend\$(newLibrary[\w:]+)', code)
    print(driver, "library calls", [s.decode() for s in calls])
    return {s.decode() for s in calls}


def check(root, reference=None):
    driver = root / "libMoltenVK.dylib"
    subprocess.run(["codesign", "--verify", "--strict", driver], check=True)
    manifest = json.loads((root / "utilities/manifest.json").read_text())
    library = (root / "utilities/commands.metallib").read_bytes()
    if hashlib.sha256(library).hexdigest() != manifest["sha256"]["commands.metallib"]:
        raise ValueError("command library differs from its build manifest")
    if driver.read_bytes().count(library) != 1:
        raise ValueError("expected exactly one embedded copy of the offline library")
    # In the pinned tree these are the only two Metal library constructors.
    # Reject even a new spelling until the corresponding path is reviewed.
    sites = []
    for path in (root / "src/MoltenVK/MoltenVK").rglob("*"):
        if path.suffix in {".h", ".mm", ".m", ".cpp"}:
            sites.extend((path.name, name) for name in re.findall(rb"\b(newLibrary\w*)\b", path.read_bytes()))
    if sorted(sites) != [
        ("MVKShaderModule.mm", b"newLibraryWithData"),
        ("PFCommandLibrary.h", b"newLibraryWithData"),
    ]:
        raise ValueError(f"unexpected library constructors: {sites}")
    if library_selectors(driver) != {"newLibraryWithData:error:"}:
        raise ValueError("expected only binary library loads")
    if reference:
        expected = {"newLibraryWithSource:options:error:", "newLibraryWithSource:options:completionHandler:"}
        if not expected <= library_selectors(reference):
            raise ValueError("positive control did not reference both source compilers")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("build", type=Path)
    parser.add_argument("--reference", type=Path)
    args = parser.parse_args()
    check(args.build, args.reference)
