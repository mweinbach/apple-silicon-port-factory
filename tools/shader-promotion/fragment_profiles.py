#!/usr/bin/env python3
"""Print a measured fragment feature set, or check a real Cargo build against it."""
import argparse
import hashlib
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
# Each pair has an ordinary entry. Its alternate requires a GPU check in
# the very same library. The runtime opt-in is a separate Cargo feature.
_GRADIENTS = _BUILDER + """
bounded-ellipse bounded-saturates capped-mips conditional-page-address
constant-rows coordinate-clamps numeric-saturate shared-ellipse shared-line-samples
"""
_CHECKED = _GRADIENTS + " prepared-gradients"
_LATCH = _CHECKED + " prepared-pages prepared-reads latch-copies"
_SIZES = _LATCH + " mip-extrema prepared-sizes prepared-isotropic"
_SQUARES = _SIZES + " prepared-squares"
_BLEND_SQUARES = _SQUARES + " loop-defaults line-blends"
# The mesh fixtures isolate checked control flow from the optional
# loop initialization and arithmetic choices used in the draw replays.
_SINGLE = _SQUARES + " prepared-single-lines"
_CUTOUTS = _SINGLE + " prepared-cutouts"
_LOOPS = _CUTOUTS + " prepared-loops"
_LOOP_BLENDS = _LOOPS + " loop-defaults line-blends"
_REGIONS = _LOOPS + " prepared-regions"
_CASTS = _REGIONS + " compact-ftou"
_EXTREMA = _CASTS + " line-extrema"
_RANGES = _EXTREMA + " prepared-ranges"
_SCALES = _RANGES + " prepared-scales"
_ENDPOINTS = _SCALES + " prepared-endpoints"
_OUTPUTS = _ENDPOINTS + " output-vectors"
_SPANS = _OUTPUTS + " prepared-spans"
_SPAN_BLENDS = _SPANS + " loop-defaults line-blends"
_CHANNELS = _SPANS + " prepared-channels"
_CHANNEL_BLENDS = _CHANNELS + " loop-defaults line-blends"
_OBSERVED = " observed-extrema positive-roots"
_HANDLES = _OBSERVED + " prepared-inert prepared-handles"
_PLANES = _HANDLES + " prepared-planes prepared-zeros prepared-quarters"
_RANKS = _PLANES + " prepared-prefixes prepared-priority prepared-offsets"
_MESH_FEATURE = "experimental-prepared-gradients"
PROFILES = {
    "shared-guards": _GUARDS,
    "shared-builder": _BUILDER,
    "paired-mips": _BUILDER + " mip-pairs",
    "short-lines": _GRADIENTS,
    "short-blends": _GRADIENTS + " line-blends",
    "checked-lines": _CHECKED,
    "checked-blends": _CHECKED + " line-blends",
    "checked-latch": _LATCH,
    "checked-views": _SIZES + " loop-defaults",
    "checked-squares": _SQUARES,
    "checked-square-blends": _BLEND_SQUARES,
    "checked-bounds": _BLEND_SQUARES + " normal-bounds",
    "checked-single-lines": _SINGLE,
    "checked-cutouts": _CUTOUTS,
    "checked-loops": _LOOPS,
    "checked-loop-blends": _LOOP_BLENDS,
    "checked-loop-bounds": _LOOP_BLENDS + " normal-bounds",
    "checked-regions": _REGIONS,
    "checked-casts": _CASTS,
    "checked-extrema": _EXTREMA,
    "checked-ranges": _RANGES,
    "checked-scales": _SCALES,
    "checked-endpoints": _ENDPOINTS,
    "checked-outputs": _OUTPUTS,
    "checked-spans": _SPANS,
    "checked-span-blends": _SPAN_BLENDS,
    "checked-span-bounds": _SPAN_BLENDS + " normal-bounds",
    "checked-channels": _CHANNELS,
    "checked-channel-blends": _CHANNEL_BLENDS,
    "checked-channel-bounds": _CHANNEL_BLENDS + " normal-bounds",
    "checked-ranks": _CHANNELS + _RANKS,
    "checked-rank-blends": _CHANNEL_BLENDS + _RANKS,
    "checked-rank-bounds": _CHANNEL_BLENDS + _RANKS + " normal-bounds",
    "checked-planes": _CHANNELS + _PLANES,
    "checked-plane-blends": _CHANNEL_BLENDS + _PLANES,
    "checked-plane-bounds": _CHANNEL_BLENDS + _PLANES + " normal-bounds",
    "checked-span-plane-bounds": _SPAN_BLENDS + _PLANES + " normal-bounds",
    "checked-handles": _CHANNELS + _HANDLES,
    "checked-handle-blends": _CHANNEL_BLENDS + _HANDLES,
    "checked-handle-bounds": _CHANNEL_BLENDS + _HANDLES + " normal-bounds",
    "checked-span-handle-bounds": _SPAN_BLENDS + _HANDLES + " normal-bounds",
    "checked-floats": _CHANNELS + _OBSERVED,
    "checked-float-blends": _CHANNEL_BLENDS + _OBSERVED,
    "checked-float-bounds": _CHANNEL_BLENDS + _OBSERVED + " normal-bounds",
    "checked-span-floats": _SPAN_BLENDS + _OBSERVED,
    "checked-span-float-bounds": _SPAN_BLENDS + _OBSERVED + " normal-bounds",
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


def check_mesh(crate, transcript, expected):
    # Bind the runtime to the exact Cargo transcript already used for the
    # compiler identity. A compiler-only build may contain all three Metal
    # functions without ever creating the companion render pipelines.
    data = transcript.read_bytes()
    if hashlib.sha256(data).hexdigest() != expected:
        raise ValueError("Cargo transcript changed during verification")
    rows = (json.loads(line) for line in data.splitlines())
    runtime = compiler_build.one(
        (e for e in rows if e["reason"] == "compiler-artifact"
         and e["target"]["name"] == "d3d12_metal" and e["target"]["kind"] == ["lib"]),
        "d3d12-metal library")
    source = crate.resolve().parent / "d3d12-metal/src/lib.rs"
    if Path(runtime["target"]["src_path"]).resolve() != source:
        raise ValueError("unexpected d3d12-metal checkout")
    if runtime["features"] != [_MESH_FEATURE]:
        raise ValueError("expected only the prepared mesh feature on d3d12-metal")
    return runtime["features"]


def required(profile, crate, mesh):
    wanted = features(profile, crate)
    if mesh and _MESH_FEATURE not in wanted:
        raise ValueError("mesh routing requires a prepared fragment profile")
    return wanted


def verify(profile, crate, transcript, executable, mesh=False):
    wanted = required(profile, crate, mesh)
    result = compiler_build.verify(transcript, executable, crate)
    check_features(wanted, result["features"])
    if mesh:
        result["mesh_features"] = check_mesh(crate, transcript, result["cargo_sha256"])
    return dict(result, fragment_profile=profile)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("profile", choices=sorted(PROFILES))
    parser.add_argument("--crate", type=Path, default=CRATE,
                        help="trusted dxil-metal tree used for the build and identity check")
    parser.add_argument("--verify", nargs=2, metavar=("TRANSCRIPT", "EXECUTABLE"), type=Path,
                        help="check the full Cargo JSON log, active passes and program fingerprint")
    parser.add_argument("--mesh", action="store_true",
                        help="include and check the d3d12-metal indirect mesh routing feature")
    args = parser.parse_args()
    try:
        if args.verify is None:
            flags = ["dxil-metal/" + x for x in required(args.profile, args.crate, args.mesh)]
            if args.mesh:
                flags.append("d3d12-metal/" + _MESH_FEATURE)
            print(",".join(flags))
        else:
            print(json.dumps(verify(args.profile, args.crate, *args.verify, mesh=args.mesh), sort_keys=True))
    except (KeyError, OSError, TypeError, ValueError, subprocess.CalledProcessError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
