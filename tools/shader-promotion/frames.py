"""Read port-loader frame breakdowns and full port-factory frame-report envelopes."""

import math
import re

from proof import canonical, hex_id, integer, items, name, number, obj, require, where

PACING = {"gpu": "gpu_busy_ms", "dt": "dt_ms", "encode": "cs_encode_ms"}
STATS = ("mean", "p50", "p95", "p99")


def unwrap(doc):
    if "command" in doc:
        require(
            doc["command"] == "frame-report"
            and doc["ok"] is True
            and integer(doc["exit_code"], "exit_code") == 0
            and doc["error"] is None
            and integer(doc["schema_version"], "envelope version") == 1,
            "need a successful v1 frame-report envelope",
        )
        doc = obj(doc["data"])
    require(
        integer(doc["schema_version"], "report version") == 1 and "frames" in doc,
        "need a complete v1 frame breakdown (omit --frame)",
    )
    return doc


def check_distribution(source, values):
    # Match frame_breakdown::compute_dist, including Rust's positive half-up
    # index. Both frame samples and summary fields are rounded to four decimals.
    s = sorted(values)
    observed = {"mean": math.fsum(s) / len(s), "min": s[0], "max": s[-1]}
    for q in (50, 95, 99):
        observed[f"p{q}"] = s[math.floor(q / 100 * (len(s) - 1) + 0.5)]
    for key, value in observed.items():
        reported = number(source[key], key)
        require(
            abs(reported - value) <= 0.000101, f"{key} disagrees with frame samples ({reported} vs {value})"
        )
    return {k: number(source[k], k) for k in STATS}


def summarize(doc):
    """Return useful data even for old captures. Blockers preclude promotion."""
    doc = unwrap(doc)
    issues = []
    win, pace = obj(doc["window"]), obj(doc["present_pacing"])
    frames = items(doc["frames"], "frames")
    first = integer(win["first_frame"], "first_frame", 1)
    count = len(frames)
    require(
        integer(win["frame_count"], "frame_count") == count
        and integer(win["last_frame"], "last_frame") == first + count - 1,
        "truncated or inconsistent frame window",
    )
    if (win.get("requested_start"), win.get("requested_end_exclusive")) != (first, first + count):
        issues.append("need a complete fixed window starting after the baseline frame")
    if count < 100:
        issues.append("need at least 100 frames for the p99 guard")
    target = obj(doc["target"])
    name(target["exe"], "report executable")
    require(all(isinstance(target[k], str) for k in ("game_dir", "manifest")), "invalid report target")
    timestamps = doc.get("clock_domain") == "mach_absolute_time_ns"
    origin = doc.get("clock_origin_ns") if timestamps else None
    if not timestamps:
        issues.append("missing Mach clock for run order")
    elif origin is None:
        issues.append("missing first Present timestamp")
    else:
        integer(origin, "clock_origin_ns", 1)
    start = end = None
    sync = set()
    if "cpu_profile" not in doc or not isinstance(doc.get("correlated_frames"), list):
        issues.append("missing profile or correlated frame fields")
    if doc.get("cpu_profile") is not None:
        issues.append("CPU sampling enabled")
    if (
        type(pace.get("captured_frames")) is not int
        or pace["captured_frames"] != 0
        or any(obj(f).get("captured") is not False for f in frames)
    ):
        issues.append("captured or unmarked frames in timing window")
    for i, f in enumerate(frames, first):
        require(integer(f["frame"], "frame") == i, "missing, duplicated or reordered frame")
        sync.add(integer(f["sync"], "sync"))
        if timestamps:
            a = integer(f["host_start_ts_ns"], "host_start_ts_ns", 1)
            b = integer(f["host_end_ts_ns"], "host_end_ts_ns", 1)
            require((end is None or a == end) and b > a, "discontinuous host timestamps")
            require(
                abs(number(f["dt_ms"], "dt_ms", positive=True) - (b - a) / 1e6) <= 0.000051,
                "dt_ms disagrees with host timestamps",
            )
            if origin is not None:
                require(
                    origin <= a
                    and abs(number(f["elapsed_ms"], "elapsed_ms") - (b - origin) / 1e6) <= 0.000051,
                    "elapsed_ms disagrees with first Present or host timestamps",
                )
            start, end = start or a, b
    if len(sync) != 1:
        issues.append("presentation sync changed")
    metrics = {}
    for label, field in PACING.items():
        with where(field):
            dist = check_distribution(pace[field], [number(f[field], field) for f in frames])
        if not all(dist.values()):
            issues.append(f"zero {field} statistic cannot support a relative guard")
        metrics.update({f"{label}.{key}": value for key, value in dist.items()})
    metrics["fps"] = number(win["fps"], "fps", positive=True)
    wall = number(win["wall_ms_total"], "wall_ms_total", positive=True)
    require(
        abs(wall / count - metrics["dt.mean"]) <= 0.000101
        and abs(1000 * count / wall - metrics["fps"]) <= 0.00011,
        "wall time or throughput disagrees with frame intervals",
    )

    # A null lifecycle is normal when there were no events. Absence in older
    # reports cannot establish a warm run. Conversion also needs external logs.
    if "pipeline_lifecycle" not in doc:
        issues.append("missing pipeline lifecycle field")
    elif doc["pipeline_lifecycle"] is not None:
        life = doc["pipeline_lifecycle"]
        for k in ("compiled_count", "critical_compiled", "worker_compiled", "dropped_overflow"):
            if integer(life[k], k):
                issues.append(f"pipeline_lifecycle.{k}={life[k]}")
    passes = obj(doc.get("gpu_passes") or {})
    if passes.get("timing_resolution") != "encoder_boundary":
        issues.append("need normal encoder scheduling and contributor timing")
    if type(passes.get("frames")) is not int or passes["frames"] != count:
        issues.append("GPU timing window mismatch")
    for k in ("bad", "overflow", "no_slice"):
        if type(passes.get(k)) is not int or passes[k] != 0:
            issues.append(f"missing or nonzero gpu_passes.{k}")
    if not passes.get("by_contributor"):
        issues.append("missing full-window contributor rollup")
    if "busy_ms" in passes:
        metrics["encoder_busy_ms"] = number(passes["busy_ms"], "encoder busy time")
        if not metrics["encoder_busy_ms"]:
            issues.append("no measured encoder busy time")
    else:
        issues.append("missing encoder busy time")
    if "mixed_encoder_dur_ms" in passes:
        metrics["mixed_ms"] = number(passes["mixed_encoder_dur_ms"], "mixed encoder duration")
    else:
        issues.append("missing mixed encoder bound")
    return {
        "target": target,
        "first": first,
        "frames": count,
        "sync": sorted(sync),
        "origin_ns": origin,
        "start_ns": start,
        "end_ns": end,
        "limiter": name(doc["limiter"]["primary"], "limiter"),
        "metrics": metrics,
        "blockers": issues,
        "contributors": passes.get("by_contributor", []),
    }


def check_samples(doc, manifest, observed):
    """Partial tables can contradict a rollup, but cannot establish coverage."""

    def check(contributors, queue=None):
        for c in contributors:
            k = c["key"]
            key = manifest["aliases"].get(k["portable_recipe_key"])
            if key not in observed:
                continue
            row = observed[key]
            require(
                queue is None or integer(queue, "queue") == 0,
                f"selected work outside the metered Direct queue for {key}",
            )
            stages = {s: h for s, h in obj(k["stages"]).items() if h is not None}
            require(
                k["pso_kind"] == manifest["recipes"][key]["kind"]
                and k["device_key"] == row["device_key"]
                and stages == row["stages"]
                and canonical(k["variant"]) == row["variant"],
                f"sample reveals an additional or inconsistent variant for {key}",
            )

    for table in ("top_shaders", "top_passes"):
        for item in doc["gpu_passes"].get(table, []):
            check(item["contributors"])
    for frame in doc.get("correlated_frames", []):
        for submit in frame["gpu_submits"]:
            for encoder in submit["encoders"]:
                check(encoder["contributors"], integer(submit["queue"], "queue"))


def variant_id(variant):
    """Compare the full variant, including any additional fields a newer writer records."""
    obj(variant)
    hex_id(variant["sched_salt"])
    integer(variant["tbuf_spec_gen"], "tbuf_spec_gen")
    require(len(items(variant["threadgroup"], "threadgroup")) == 3, "invalid threadgroup")
    for dim in variant["threadgroup"]:
        integer(dim, "threadgroup dimension")
    for key in (
        "tbuf_has_read",
        "tbuf_has_write",
        "tbuf_read_volatile",
        "tbuf_write_volatile",
        "icb_enabled",
        "lazy_icb",
        "pin_tg",
        "immut_opt",
        "pso_opt_v2",
        "null_ps_elided",
    ):
        require(type(variant[key]) is bool, f"invalid variant {key}")
    for key in ("tbuf_read_mask", "tbuf_write_mask"):
        require(re.fullmatch(r"0x[0-9a-f]+", variant[key]), f"invalid variant {key}")
    return canonical(variant)


def attribute(report, manifest, keys):
    """Keep the joint intervention intact and refuse ambiguous device variants.

    by_contributor is ranked and bounded. Its exclusive_excl_ms is already
    overlap-subtracted by the runtime for the Direct queue. Neither the duration
    of mixed encoders nor the sampled slow-frame timeline is additive here.
    """
    observed = {}
    for row in items(report["contributors"], "contributors"):
        k = obj(row["key"])
        raw = k["portable_recipe_key"]
        key = manifest["aliases"].get(raw)
        if key not in keys:
            continue
        with where(f"recipe {key}"):
            require(key not in observed, "multiple contributors or device variants")
            spec = manifest["recipes"][key]
            require(k["pso_kind"] == spec["kind"], "recipe kind mismatch")
            stages = {s: hex_id(h) for s, h in obj(k["stages"]).items() if h is not None}
            require(set(stages) == set(spec["inputs"]), "missing or unexpected linked stage")
            variant = variant_id(k["variant"])
            exclusive = number(row["exclusive_excl_ms"], "solo non-overlap time", positive=True)
            duration = number(row["exclusive_dur_ms"], "solo duration", positive=True)
            require(exclusive <= duration, "non-overlap time exceeds duration")
            work = {
                f"{scope}_{op}_per_frame": number(row[f"{scope}_{op}_per_frame"], op)
                for scope in ("exclusive", "total")
                for op in ("draws", "dispatches", "icb")
            }
            ops = ("dispatches",) if spec["kind"] == "compute" else ("draws", "icb")
            require(
                any(work[f"exclusive_{op}_per_frame"] > 0 for op in ops),
                "no exclusive work of the requested kind",
            )
            for op in ("draws", "dispatches", "icb"):
                require(
                    work[f"total_{op}_per_frame"] >= work[f"exclusive_{op}_per_frame"],
                    "inconsistent work counts",
                )
            observed[key] = {
                "device_key": hex_id(k["device_key"]),
                "stages": stages,
                "variant": variant,
                "threadgroup": k["variant"]["threadgroup"],
                "work": work,
                "solo_ms": exclusive,
                "duration_ms": duration,
                "mixed_bound_ms": number(row["mixed_encoder_dur_ms"], "mixed bound"),
            }
            require(
                observed[key]["mixed_bound_ms"] <= report["metrics"]["mixed_ms"],
                "mixed bound exceeds the whole window's mixed duration",
            )
    require(
        set(observed) == set(keys),
        f"missing selected contributors {sorted(set(keys) - observed.keys())} (rollup may be truncated)",
    )
    # Allow for rounding each of the independent profiler fields to four places.
    solo = math.fsum(row["solo_ms"] for row in observed.values())
    require(
        solo <= report["metrics"]["encoder_busy_ms"] + 0.000051 * (len(observed) + 1),
        "selected non-overlap time exceeds the whole window's encoder busy time",
    )
    return observed
