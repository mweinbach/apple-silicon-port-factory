#!/usr/bin/env python3
"""Print a measured fragment feature set, or check a real Cargo build against it."""
import argparse
import json
from pathlib import Path
import subprocess
import tomllib

import compiler_build


# These are full resolved dxil-metal feature sets. Keep transitive names
# explicit. A new implied pass changes the experiment and needs fresh data.
_GUARDS = """
channel-vectors constant-cbv constant-srvs coordinate-casts fragment-tail
grouped-texture-loads indexed-reuse mip-extents page-groups predicated-pages
predicated-scalars primary-mip quad-read-loops repeat-levels shared-filters
shared-gradients shared-levels shared-pages shared-sample-guards
shared-texture-base short-gradient-lines structured-fields
"""
_BUILDER = _GUARDS + """
adjacent-tests complement-comparisons coordinate-fractions direct-phi-edges
directory-loads directory-owner distinct-mips early-page-rank entry-words
footprint-edges fragment-joins guarded-endpoints guarded-roots joined-arithmetic
linear-mip-pairs null-regions ordered-saturate outline-footprints packed-taps
scalar-identities shared-footprints shared-pixel-outputs
"""
PROFILES = {
    "shared-guards": _GUARDS,
    "shared-builder": _BUILDER,
    "paired-mips": _BUILDER + " mip-pairs",
}
CRATE = Path(__file__).resolve().parents[2] / "crates/dxil-metal"


def features(profile, crate):
    names = ["experimental-" + x for x in PROFILES[profile].split()]
    wanted = set(names)
    if len(names) != len(wanted):
        raise ValueError("duplicate fragment feature")
    with (crate / "Cargo.toml").open("rb") as stream:
        manifest = tomllib.load(stream)["features"]
    for name in sorted(wanted):
        if name not in manifest:
            raise ValueError(f"missing feature {name}")
        for implied in manifest[name]:
            if implied not in wanted:
                raise ValueError(f"{name} unexpectedly enables {implied}")
    return sorted(wanted)


def check_features(wanted, built):
    # Keep the same exclusions as dxil-metal/build.rs. A program in this
    # experiment must actually have the Metal backend.
    if len(built) != len(set(built)) or "metal" not in built:
        raise ValueError("expected a Metal build with distinct features")
    active = set(built) - {"default", "metal", "tools"}
    missing = sorted(set(wanted) - active)
    extra = sorted(active - set(wanted))
    if missing or extra:
        raise ValueError(f"feature mismatch (missing {missing}, extra {extra})")


def verify(profile, crate, transcript, executable):
    wanted = features(profile, crate)
    result = compiler_build.verify(transcript, executable, crate)
    check_features(wanted, result["features"])
    return dict(result, fragment_profile=profile)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("profile", choices=sorted(PROFILES))
    parser.add_argument("--crate", type=Path, default=CRATE,
                        help="trusted dxil-metal tree used for the build and identity check")
    parser.add_argument("--verify", nargs=2, metavar=("TRANSCRIPT", "EXECUTABLE"), type=Path,
                        help="check the full Cargo JSON log, active passes and program fingerprint")
    args = parser.parse_args()
    try:
        if args.verify is None:
            print(",".join("dxil-metal/" + x for x in features(args.profile, args.crate)))
        else:
            print(json.dumps(verify(args.profile, args.crate, *args.verify), sort_keys=True))
    except (KeyError, OSError, TypeError, ValueError, subprocess.CalledProcessError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
