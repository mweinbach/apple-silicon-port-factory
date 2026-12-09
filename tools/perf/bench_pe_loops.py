#!/usr/bin/env python3
"""Time verified, position-independent loop fragments from locally owned x64 PEs.

Build the release test executable once and start a new process per PE. The
Rust harness preflights the original instructions on sandbox input, checks
all four tiers for each measurement, and prints timings only on success.
The JSON summary omits guest paths, virtual addresses and executable bytes.
"""

import argparse
from collections import Counter, defaultdict
import json
from math import isfinite
import os
from pathlib import Path
import re
from statistics import geometric_mean, median, quantiles
import subprocess
import tempfile

from bench_nojit import digest, require

TEST = "emu::verify::loops::bench::bench_pe_loops"
TARGET = "aarch64-apple-darwin"
TIERS = ("fast", "loops", "jit", "aot")
FRAGMENT = re.compile(
    r"fragment family=(\w+) rva=([0-9a-f]+) length=(\d+) trips=(\d+) "
    + " ".join(rf"{tier}=([0-9]+\.[0-9]+)" for tier in TIERS)
)
SAMPLING = re.compile(r"sampling family=(\w+) candidates=(\d+) tried=(\d+) timed=(\d+)")


def parse(log):
    require(log.count("test result:") == 1 and
            "test result: ok. 1 passed; 0 failed; 0 ignored;" in log, "incomplete run")
    rows, sampling, seen = [], {}, set()
    for line in log.splitlines():
        # libtest prefixes the first output line with the test name.
        line = line.removeprefix(f"test {TEST} ... ")
        if "fragment family=" in line:
            m = FRAGMENT.fullmatch(line)
            require(m, "malformed fragment")
            family, rva, length, trips = m.groups()[:4]
            require(int(rva, 16) not in seen and 2 <= int(length) <= 32 and int(trips) == 256,
                    "duplicate or invalid loop")
            seen.add(int(rva, 16))
            values = dict(zip(TIERS, map(float, m.groups()[4:])))
            require(all(isfinite(t) and t > 0 for t in values.values()), "invalid timing")
            rows.append({"family": family, "length": int(length), **values})
        elif "sampling family=" in line:
            m = SAMPLING.fullmatch(line)
            require(m and m[1] not in sampling, "malformed or duplicate sample count")
            candidates, tried, timed = map(int, m.groups()[1:])
            require(0 < tried <= min(256, candidates) and timed <= min(24, tried)
                    and (timed == 24 or tried == min(256, candidates)), "incomplete sampling")
            sampling[m[1]] = dict(candidates=candidates, tried=tried, timed=timed)
    counted = Counter(row["family"] for row in rows)
    require(rows and counted.keys() <= sampling.keys() and
            all(counted[k] == v["timed"] for k, v in sampling.items()), "missing timing or sample count")
    return rows, sampling


def summarize(rows):
    require(rows, "no verified timing samples")
    stats = {
        "timed": len(rows),
        "faster_than_fast": sum(r["loops"] < r["fast"] for r in rows),
        "faster_than_jit": sum(r["loops"] < r["jit"] for r in rows),
        "within_2x_jit": sum(r["loops"] <= 2 * r["jit"] for r in rows),
        "median_ns_per_trip": {t: median(r[t] for r in rows) for t in TIERS},
    }
    for a, b in (("fast", "loops"), ("loops", "jit"), ("aot", "jit")):
        ratios = [r[a] / r[b] for r in rows]
        stats[f"{a}_over_{b}"] = {
            "median": median(ratios), "geomean": geometric_mean(ratios),
            "p90": quantiles(ratios, n=10, method="inclusive")[8] if len(rows) > 1 else ratios[0],
            "max": max(ratios),
        }
    return stats


def aggregate(modules):
    rows, families, counts = [], defaultdict(list), defaultdict(Counter)
    for items, sampling in modules:
        rows.extend(items)
        for row in items:
            families[row["family"]].append(row)
        for name, numbers in sampling.items():
            counts[name].update(numbers)
    summary = summarize(rows)
    summary.update({k: sum(c[k] for c in counts.values()) for k in ("candidates", "tried")})
    summary["families"] = {
        k: {**counts[k], **(summarize(families[k]) if families[k] else {})} for k in sorted(counts)
    }
    return summary


def build(root):
    cmd = ["cargo", "test", "--locked", "--release", "-p", "x86-runtime", "--lib",
           "--target", TARGET, "--no-run", "--message-format=json-render-diagnostics"]
    with (root / "build.log").open("w") as err:
        proc = subprocess.run(cmd, cwd=Path(__file__).resolve().parents[2], stdout=subprocess.PIPE,
                              stderr=err, text=True, check=True)
    artifacts = [json.loads(line) for line in proc.stdout.splitlines() if line.startswith("{")]
    matches = [r["executable"] for r in artifacts if r["reason"] == "compiler-artifact"
               and r["target"]["name"] == "x86_runtime" and r.get("executable") and r["profile"]["test"]]
    require(len(matches) == 1, "could not identify the release test executable")
    return Path(matches[0])


def add_binary_options(parser):
    parser.add_argument("--test-binary", type=Path,
                        help="Reuse a release x86-runtime lib test executable across groups")
    parser.add_argument("--test-sha256", help="Require this SHA-256 before running the first PE")


def resolve_binary(args, root):
    binary = args.test_binary.resolve(strict=True) if args.test_binary else build(root)
    host_sha = digest(binary)
    if args.test_sha256 is not None:
        require(args.test_sha256.lower() == host_sha, "unexpected test executable SHA-256")
    return binary, host_sha


def run(binary, pe, dest):
    dest.mkdir()
    env = {k: v for k, v in os.environ.items() if not k.startswith(("AW2_", "PORT_"))}
    env.update(PORT_INTERP_BENCH_PE=str(pe), PORT_INTERP_LOOPS="1", PORT_INTERP_ARM64="0",
               AW2_JIT="1", AW2_JIT_HOT="1", PORT_AOT="0", PORT_AOT_OPT="1", PORT_JIT_OPT="13",
               PORT_JIT_TSO="1", PORT_JIT_TSO_VEC="1", PORT_JIT_FAST_NAN="0",
               PORT_JIT_BUDGET_LIGHT="0", PORT_AOT_DIR=str(dest / "cache"), PORT_LOG_DIR=str(dest),
               TRANSLATOR_HOME=str(dest / "home"))
    log = dest / "test.log"
    with log.open("w") as out:
        p = subprocess.run([binary, TEST, "--ignored", "--exact", "--nocapture", "--test-threads=1"],
                           stdout=out, stderr=subprocess.STDOUT, env=env, timeout=600)
    require(p.returncode == 0, f"test exited {p.returncode}, see {log}")
    return parse(log.read_text())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("pe", nargs="+", type=Path)
    parser.add_argument("--out-root", type=Path, default=Path("out/pe-loop-timings"))
    add_binary_options(parser)
    args = parser.parse_args()
    args.out_root.mkdir(parents=True, exist_ok=True)
    root = Path(tempfile.mkdtemp(prefix="run-", dir=args.out_root.resolve()))
    print(f"Logs in {root}", flush=True)
    files = [(path.resolve(strict=True), digest(path)) for path in args.pe]
    require(len(set(sha for _, sha in files)) == len(files), "duplicate guest content")
    binary, host_sha = resolve_binary(args, root)
    modules, errors, samples = [], [], []
    for i, (pe, sha) in enumerate(files):
        name = f"module-{i:03}"
        try:
            data = run(binary, pe, root / name)
            require(digest(pe) == sha, "guest changed during measurement")
        except (RuntimeError, subprocess.TimeoutExpired) as error:
            errors.append({"module": name, "error": str(error)})
            print(name, error, flush=True)
            continue
        samples.append(data)
        report = aggregate([data])
        modules.append({"module": name, "sha256": sha, **report})
        print(f"{name} timed {report['timed']} of {report['tried']} attempted", flush=True)
    require(digest(binary) == host_sha, "test executable changed during measurement")
    result = dict(test_sha256=host_sha, modules=modules, errors=errors)
    if not errors:
        result["summary"] = aggregate(samples)
    (root / "results.json").write_text(json.dumps(result, indent=2) + "\n")
    require(not errors, f"{len(errors)} incomplete modules, withholding aggregate")
    print(json.dumps({k: v for k, v in result["summary"].items() if k != "families"}, indent=2))


if __name__ == "__main__":
    main()
