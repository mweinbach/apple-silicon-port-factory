"""Evidence validation and the small build-host bridge to dxil-metal."""

from contextlib import contextmanager
import hashlib
import json
import math
import os
from pathlib import Path
import re
import subprocess
import tempfile


class Refusal(ValueError):
    pass


def require(ok, message):
    if not ok:
        raise Refusal(message)


@contextmanager
def where(label):
    try:
        yield
    except (ValueError, KeyError, TypeError, OSError, OverflowError) as error:
        raise Refusal(f"{label}: {error}") from error


def obj(value, label="object"):
    require(isinstance(value, dict), f"expected {label}")
    return value


def fields(value, names):
    expected = set(names.split() if isinstance(names, str) else names)
    actual = set(obj(value))
    require(
        actual == expected,
        f"wrong fields, missing {sorted(expected - actual)}, extra {sorted(actual - expected)}",
    )
    return value


def items(value, label):
    require(isinstance(value, list) and value, f"need a nonempty {label} array")
    return value


def name(value, label):
    require(isinstance(value, str) and value.strip() and value.isprintable(), f"invalid {label}")
    return value


def hex_id(value, size=32):
    require(
        isinstance(value, str) and re.fullmatch(f"[0-9a-f]{{{size}}}", value),
        f"expected {size} lowercase hex digits, got {value!r}",
    )
    return value


def integer(value, label, minimum=0):
    require(type(value) is int and value >= minimum, f"{label} must be an integer >= {minimum}")
    return value


def number(value, label, *, positive=False):
    require(
        type(value) in (int, float) and math.isfinite(value) and (value > 0 if positive else value >= 0),
        f"invalid {label}: {value!r}",
    )
    return float(value)


def zero(record, *keys):
    for key in keys:
        require(integer(record[key], key) == 0, f"{key}={record[key]}, expected zero")


def canonical(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"), allow_nan=False)


def parse(data):
    def unique(pairs):
        result = {}
        for key, value in pairs:
            require(key not in result, f"duplicate JSON field {key!r}")
            result[key] = value
        return result

    def finite(raw):
        value = float(raw)
        require(math.isfinite(value), f"nonfinite JSON number {raw}")
        return value

    return obj(
        json.loads(data.decode("utf-8"), object_pairs_hook=unique, parse_constant=finite, parse_float=finite)
    )


def sha(data):
    return hashlib.sha256(data).hexdigest()


def digest(file):
    require(file.is_file(), f"missing regular file {file}")
    h = hashlib.sha256()
    with file.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            h.update(block)
    require(file.stat().st_size > 0, f"empty file {file}")
    return h.hexdigest()


def checked(base, ref):
    """Check a nonempty file relative to the document containing its reference."""
    fields(ref, "path sha256")
    file = base / name(ref["path"], "file path")
    require(digest(file) == hex_id(ref["sha256"], 64), f"SHA-256 mismatch for {file}")
    return file


def bridge(*args, trial=None, stdin=""):
    here = Path(__file__).resolve().parent
    env = os.environ.copy()
    env.setdefault("CARGO_BUILD_JOBS", "4")
    env.setdefault("CARGO_TARGET_DIR", str(here.parents[1] / "target"))
    env["PORT_SHADER_CACHE_FALLBACK"] = "0"
    env["PORT_SHADER_COMPILER"] = "prefer-native"
    env.pop("PORT_SHADER_SELECTION", None)
    if trial is not None:
        env["PORT_SHADER_SELECTION"] = str(trial.resolve(strict=True))
    cmd = [
        "cargo",
        "run",
        "--quiet",
        "--locked",
        "--offline",
        "--manifest-path",
        str(here / "Cargo.toml"),
        "--",
        *args,
    ]
    p = subprocess.run(cmd, env=env, input=stdin, text=True, capture_output=True)
    require(p.returncode == 0, f"dxil-metal {args[0]} failed: {p.stderr.strip()}")
    return p.stdout.splitlines()


def inventory(manifest):
    header, *rows = bridge("inventory", manifest)
    tag, fingerprint, recipes, blobs = header.split()
    require(tag == "manifest", "invalid manifest response")
    result = {
        "manifest": hex_id(fingerprint),
        "records": int(recipes),
        "verified_blobs": int(blobs),
        "recipes": {},
        "aliases": {},
        "excluded": {},
    }
    seen = set()
    for row in rows:
        if row.startswith("excluded "):
            _, raw, kind = row.split()
            seen.add(hex_id(raw))
            require(result["excluded"].setdefault(raw, kind) == kind, f"ambiguous excluded key {raw}")
            continue
        tag, raw, key, kind, root, *stages = row.split()
        require(tag == "recipe" and kind in ("compute", "graphics"), "invalid recipe response")
        seen.add(hex_id(raw))
        data = {"kind": kind, "root": root, "inputs": dict(s.split("=") for s in stages)}
        require(result["recipes"].setdefault(key, data) == data, f"ambiguous policy key {key}")
        for alias in (raw, key):
            require(result["aliases"].setdefault(alias, key) == key, f"ambiguous recipe {alias}")
    require(len(seen) == result["records"], "incomplete recipe inventory")
    require(result["excluded"].keys().isdisjoint(result["aliases"]), "excluded recipe aliases a policy key")
    return result


def compilers(trial=None):
    (line,) = bridge("compiler")
    target, compiler, reference = line.split()
    require(re.fullmatch(r"pf2-mixed-[0-9a-f]{32}", compiler), "invalid unfiltered mixed identity")
    require(re.fullmatch(r"ir[a-zA-Z0-9.-]+", reference), "invalid MSC identity")
    result = {"deployment": target, "compiler": compiler, "reference": reference}
    if trial is not None:
        (line,) = bridge("compiler", trial=trial)
        selected_target, selected, _ = line.split()
        # Only the unfiltered identity has a specified on-disk selection
        # spelling. Treat the actual player namespace as an opaque directory.
        require(
            selected_target == target
            and selected != reference
            and re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9._-]*", selected),
            "invalid selected compiler identity or target",
        )
        require(
            selected != compiler,
            "selection did not change the mixed namespace. Use a build with selection support",
        )
        result.update(candidate=selected, selection_sha256=digest(trial))
    return result


def selection(compiler, keys):
    require(re.fullmatch(r"pf2-mixed-[0-9a-f]{32}", compiler), "invalid mixed compiler")
    keys = [hex_id(key) for key in items(keys, "policy keys")]
    require(len(keys) == len(set(keys)), "duplicate policy key")
    lines = ["port-shader-selection-v1", f"compiler {compiler}"]
    return ("\n".join(lines + [f"native {key}" for key in sorted(keys)]) + "\n").encode("utf-8")


def verify_entries(expected, hashes, caches):
    """Bind report stage keys to immutable input bytes and the recorded producer.

    expected maps key to (arm, namespace, stage, threadgroup, reported producer). Decode a copy
    because the player's cache reader may remove an entry that fails its checksum.
    """
    fields(hashes, expected)
    require(expected, "no observed cache entries")
    with tempfile.TemporaryDirectory() as scratch:
        for key, (arm, namespace, _, _, _) in expected.items():
            file = caches[arm] / namespace / key[:2] / (key + ".aw2s")
            data = file.read_bytes()
            require(sha(data) == hex_id(hashes[key], 64), f"saved shader changed: {file}")
            (Path(scratch) / file.name).write_bytes(data)
        seen = set()
        for line in bridge("entries", scratch, stdin="".join(k + "\n" for k in sorted(expected))):
            key, stage, producer, group = line.split()
            arm, _, wanted, dimensions, reported = expected[key]
            require(key not in seen and stage == wanted, f"duplicate or incorrect stage for {key}")
            require(group == dimensions, f"reflected threadgroup differs from timed variant for {key}")
            allowed = {"msc"} if arm == "A" else {"native-dxil", "native-dxbc"}
            require(producer in allowed, f"{arm} {stage} {key} has producer {producer}")
            require(reported is None or reported == producer, f"frame producer disagrees for {key}")
            print(f"  {arm} {stage} {key} {producer} threadgroup={group} sha256={hashes[key]}")
            seen.add(key)
        require(seen == set(expected), "missing decoded stage receipts")
