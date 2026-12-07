#!/usr/bin/env python3
"""Compare interpreter loop plans and straight-line handlers with the generic interpreter.

Give one or more distinct, locally owned x86-64 PE files. Each module runs
in its own processes and cache directory. The summary contains hashes and
counts. Raw verifier logs can identify the local inputs and stay under out/.
"""

import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile

from bench_nojit import digest, require
from bench_pe_loops import TARGET, add_binary_options, resolve_binary

PREFIX_TEST = "emu::verify::loops::prefixes::verify_pe_prefixes"
LINK_TEST = "emu::verify::loops::links::verify_pe_links"
COUNTS = ("discovered_blocks", "loop_heads", "loop_candidates", "blocks_tested", "trials_executed",
          "loop_iterations", "loop_multi_trip_trials", "loop_declined", "trials_skipped_mem",
          "trials_skipped_unsup", "loop_mismatches")


def parse_loops(report, status, trials):
    require(report["schema_version"] == 1 and report["command"] == "verify-x86",
            "unexpected verifier schema")
    data = report["data"]
    cfg = data["config"]
    require(cfg["interp_loops_only"] and cfg["strict_nan_payload"] and not cfg["fp_only"]
            and cfg["trials"] == trials, "wrong verifier mode")
    require(data["binaries_verified"] == len(data["binaries"]) == 1 and not data["skipped"],
            "missing or skipped module")
    b = data["binaries"][0]
    require(not b["mismatches"] and data["critical_mismatches"] == b["critical_mismatches"]
            == b["loop_mismatches"] == 0, "interpreter mismatch")
    require(all(type(b[k]) is int and b[k] >= 0 for k in COUNTS), "invalid loop counts")
    n = b["trials_executed"]
    require(n == data["trials_executed"] == sum(b["loop_trials"].values())
            and b["loop_candidates"] == sum(b["loop_families"].values()), "inconsistent families")
    require(b["blocks_tested"] == data["blocks_tested"] <= b["loop_candidates"] <= b["loop_heads"]
            and b["blocks_tested"] <= n <= trials * b["blocks_tested"]
            and b["loop_multi_trip_trials"] <= n
            and n + b["loop_multi_trip_trials"] <= b["loop_iterations"], "invalid trial coverage")
    require(n + b["trials_skipped_mem"] + b["trials_skipped_unsup"] + b["loop_declined"]
            == trials * b["loop_candidates"], "unaccounted trials")
    # A module without any eligible loop still has useful prefix evidence.
    # Retain the explicit empty result and never count that module as loop-tested.
    require(status == report["exit_code"] == (0 if n else 4)
            and report["ok"] == b["passed"] == bool(n)
            and report["error"] == (None if n else "No interpreter loop trials executed"),
            "inconsistent verifier outcome")
    return {key: b[key] for key in COUNTS}


def parse_prefixes(log, status):
    rows = re.findall(r"prefixes sampled=(\d+) scalar=(\d+) vector=(\d+) partial=(\d+) skipped=(\d+)$",
                      log, re.MULTILINE)
    require(status == 0 and "test result: ok. 1 passed" in log
            and len(rows) == log.count("prefixes sampled=") == 1, "prefix test failed or missing")
    sampled, scalar, vector, partial, skipped = map(int, rows[0])
    require(scalar + vector > 0 and 4 * sampled == scalar + vector + skipped and partial <= scalar,
            "inconsistent prefix coverage")
    return dict(sampled=sampled, scalar=scalar, vector=vector, partial=partial, skipped=skipped)


def parse_links(log, status):
    keys = ("heads", "table", "rust", "guard", "partial", "refused", "unsafe_mem", "unsupported")
    pattern = "links " + " ".join(rf"{k}=(\d+)" for k in keys) + "$"
    rows = re.findall(pattern, log, re.MULTILINE)
    require(status == 0 and log.count("test result: ok. 1 passed") == 1
            and len(rows) == log.count("links heads=") == 1, "link test failed or missing")
    data = dict(zip(keys, map(int, rows[0])))
    completed = data["table"] + data["rust"]
    skipped = data["refused"] + data["unsafe_mem"] + data["unsupported"]
    require(data["partial"] <= completed and 4 * data["heads"] == completed + data["guard"] + skipped,
            "inconsistent link coverage")
    return data


def verify(pair, root, verifier, tests, trials, check_links):
    i, (pe, sha) = pair
    dest = root / f"module-{i:03}"
    dest.mkdir()
    env = {k: v for k, v in os.environ.items() if not k.startswith(("AW2_", "PORT_"))}
    env.update(PORT_INTERP_BENCH_PE=str(pe), PORT_INTERP_LOOPS="1", PORT_INTERP_ARM64="0",
               PORT_AOT="0", AW2_JIT="0", PORT_JIT_FAST_NAN="0", PORT_JIT_TSO="1", PORT_JIT_TSO_VEC="1",
               PORT_AOT_DIR=str(dest / "cache"), PORT_LOG_DIR=str(dest), TRANSLATOR_HOME=str(dest / "home"))
    cmd = [verifier, pe, "--interp-loops-only", "--trials", str(trials), "--threads", "4", "--json"]
    with (dest / "loops.json").open("w") as out, (dest / "loops.stderr").open("w") as err:
        result = subprocess.run(cmd, stdout=out, stderr=err, env=env, timeout=900)
    loops = parse_loops(json.loads((dest / "loops.json").read_text()), result.returncode, trials)
    cmd = [tests, "--exact", PREFIX_TEST, "--ignored", "--nocapture", "--test-threads=1"]
    with (dest / "prefixes.log").open("w") as out:
        result = subprocess.run(cmd, stdout=out, stderr=subprocess.STDOUT, env=env, timeout=900)
    prefixes = parse_prefixes((dest / "prefixes.log").read_text(), result.returncode)
    row = dict(module=dest.name, sha256=sha, loops=loops, prefixes=prefixes)
    if check_links:
        cmd = [tests, "--exact", LINK_TEST, "--ignored", "--nocapture", "--test-threads=1"]
        with (dest / "links.log").open("w") as out:
            result = subprocess.run(cmd, stdout=out, stderr=subprocess.STDOUT, env=env, timeout=900)
        row["links"] = parse_links((dest / "links.log").read_text(), result.returncode)
    require(digest(pe) == sha, f"{dest.name} changed during verification")
    count = loops["trials_executed"] or "no coverage"
    suffix = f", ARM64 links {row['links']['table']}" if check_links else ""
    print(f"{dest.name} loop trials {count}, prefix trials {prefixes['scalar'] + prefixes['vector']}{suffix}",
          flush=True)
    return row


def main():
    release = Path(os.environ.get("CARGO_TARGET_DIR", "target")) / TARGET / "release"
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("pe", nargs="+", type=Path)
    parser.add_argument("--verifier", type=Path, default=release / "x86-verify")
    parser.add_argument("--verifier-sha256", help="Require this x86-verify SHA-256 before verification")
    add_binary_options(parser)
    parser.add_argument("--out-root", type=Path, default=Path("out/pe-loop-checks"))
    parser.add_argument("--trials", type=int, default=4, help="loop trials per candidate, prefixes always use four")
    parser.add_argument("--jobs", type=int, default=1, help="concurrent modules, four verifier threads each")
    parser.add_argument("--links", action="store_true",
                        help="also check direct transfers between decoded prefixes, four trials per head")
    args = parser.parse_args()
    if args.jobs < 1 or args.trials < 1:
        parser.error("jobs and trials must be positive")
    files = [(pe.resolve(strict=True), digest(pe)) for pe in args.pe]
    require(len(set(h for _, h in files)) == len(files), "duplicate guest content")
    args.out_root.mkdir(parents=True, exist_ok=True)
    root = Path(tempfile.mkdtemp(prefix="run-", dir=args.out_root.resolve()))
    print(f"Logs in {root}", flush=True)
    verifier = args.verifier.resolve(strict=True)
    verifier_sha = digest(verifier)
    if args.verifier_sha256 is not None:
        require(args.verifier_sha256.lower() == verifier_sha, "unexpected verifier SHA-256")
    tests, test_sha = resolve_binary(args, root)
    hashes = dict(verifier=verifier_sha, tests=test_sha)
    with ThreadPoolExecutor(max_workers=args.jobs) as workers:
        pending = [workers.submit(verify, pair, root, verifier, tests, args.trials, args.links)
                   for pair in enumerate(files)]
        modules = [p.result() for p in pending]
    require(hashes == dict(verifier=digest(verifier), tests=digest(tests)), "host binary changed")
    totals = dict(modules=len(files), modules_with_loops=sum(bool(m["loops"]["trials_executed"]) for m in modules))
    for key in (("loops", "prefixes", "links") if args.links else ("loops", "prefixes")):
        combined = Counter()
        for module in modules:
            combined.update(module[key])
        totals[key] = dict(combined)
    report = dict(sha256=hashes, loop_trials=args.trials, modules=modules, summary=totals)
    (root / "results.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(totals, indent=2))
    require(totals["modules_with_loops"], "no executable loop trials in this set")
    if args.links:
        require(totals["links"]["table"] > 0, "no ARM64 table links executed in this set")


if __name__ == "__main__":
    main()
