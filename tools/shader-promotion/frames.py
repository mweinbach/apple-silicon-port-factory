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


def joined_window(doc):
    """A factory recipe join, when supplied, must describe this same window."""
    if "pso_join" not in doc:
        return None
    join = obj(doc["pso_join"])
    require(
        integer(join["schema_version"], "join version") == 1
        and join["scope"] == "window"
        and join["frame"] is None,
        "need a complete v1 recipe join",
    )
    for field in ("target", "window", "limiter"):
        require(canonical(join[field]) == canonical(doc[field]), f"joined {field} disagrees with report")
    require(
        join["timing_resolution"] == (doc.get("gpu_passes") or {}).get("timing_resolution"),
        "joined timing resolution disagrees with report",
    )
    return {
        "scene": name(join["scene"], "joined scene"),
        "manifest": hex_id(join["manifest"]["content_digest"]),
    }


def policy_key(manifest, raw):
    # The factory recognizes either case. Detect even a conflicting secondary
    # spelling, while requiring the actual timed key to be the writer's lowercase.
    return manifest["aliases"].get(raw.lower()) if isinstance(raw, str) else None


def check_join(doc, header, manifest, observed, scene):
    """Use the optional join to veto contradictions. Timings still come from the raw rollup."""
    if header is None:
        return
    require(header["scene"] == scene, "joined scene differs from plan")
    require(header["manifest"] == manifest["manifest"], "joined manifest differs from plan")
    summary = doc["pso_join"]["manifest"]
    require(
        integer(summary["unique_recipes"], "joined unique recipes") == manifest["records"]
        and integer(summary["verified_blobs"], "joined verified blobs") == manifest["verified_blobs"]
        and summary["ambiguous_keys"] == [],
        "joined manifest counts or identities disagree with inventory",
    )
    seen = set()
    for row in items(doc["pso_join"]["rows"], "joined rows"):
        require(isinstance(row["conflicting_keys"], list), "invalid joined contributor conflicts")
        for conflict in row["conflicting_keys"]:
            require(
                policy_key(manifest, obj(conflict).get("portable_recipe_key")) not in observed,
                "conflicting contributor identity for selected recipe in join",
            )
        key = policy_key(manifest, row["portable_recipe_key"])
        if key not in observed:
            continue
        with where(f"joined recipe {key}"):
            require(key not in seen, "multiple joined variants")
            seen.add(key)
            require(not row["conflicting_keys"], "conflicting contributor definitions on selected row")
            require(
                row["scene"] == scene
                and row["frame"] is None
                and row["match_status"] == "matched"
                and row["device_key_known"] is True
                and row["timing_source"] == "by_contributor"
                and row["rollup_problem"] is None,
                "need a matched full-window contributor",
            )
            spec, receipt = manifest["recipes"][key], observed[key]
            stages = {s: h for s, h in obj(row["compiled_stages"]).items() if h is not None}
            original = obj(row["original"])
            kinds = ("graphics", "graphics_icb") if spec["kind"] == "graphics" else ("compute",)
            require(
                row["portable_recipe_key"] == receipt["key"]["portable_recipe_key"]
                and row["pso_kind"] == spec["kind"]
                and original["kind"] in kinds
                and original["root_signature_hash"] == spec["root"]
                and original["stage_hashes"] == spec["inputs"]
                and all(
                    canonical(row[field]) == canonical([receipt["contrib_id"]])
                    for field in ("contributor_ids", "rollup_contributor_ids")
                )
                and row["device_key"] == receipt["device_key"]
                and stages == receipt["stages"]
                and row.get("stage_producers") == receipt["key"].get("stage_producers")
                and canonical(row["variant"]) == receipt["variant"],
                "joined identity disagrees",
            )
            for field, metric in (
                ("exclusive_excl_ms", "solo_ms"),
                ("exclusive_dur_ms", "duration_ms"),
                ("mixed_encoder_dur_ms", "mixed_bound_ms"),
            ):
                require(number(row[field], field) == receipt[metric], f"joined {field} disagrees with rollup")
            for field, scope in (
                ("dispatches_per_frame", "total"),
                ("exclusive_dispatches_per_frame", "exclusive"),
            ):
                require(
                    number(row[field], field) == receipt["work"][f"{scope}_dispatches_per_frame"],
                    f"joined {field} disagrees with rollup",
                )
    require(seen == set(observed), "selected recipe missing from join")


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
        "join": joined_window(doc),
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
    # IDs are local to this report. A conflicting definition can have a
    # completely different portable key, including an unselected one.
    ids = {row["contrib_id"]: key for key, row in observed.items()}
    require(len(ids) == len(observed), "selected recipes share a contributor ID")

    def check(contributors, queue=None, field="key"):
        for c in contributors:
            k = c[field]
            cid = c.get("contrib_id")
            key = ids.get(cid) or policy_key(manifest, obj(k or {}).get("portable_recipe_key"))
            if key not in observed:
                continue
            row = observed[key]
            require(
                queue is None or integer(queue, "queue") == 0,
                f"selected work outside the metered Direct queue for {key}",
            )
            require(
                integer(cid, "contrib_id", 1) == row["contrib_id"] and canonical(k) == canonical(row["key"]),
                f"additional contributor or inconsistent variant for {key}",
            )

    check(doc["gpu_passes"]["by_contributor"])
    check((doc.get("pipeline_lifecycle") or {}).get("events", []), field="contributor")
    for table in ("top_shaders", "top_passes"):
        for item in doc["gpu_passes"].get(table, []):
            check(item["contributors"])
    for frame in doc.get("correlated_frames", []):
        check(frame.get("pipeline_events", []), field="contributor")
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
        key = policy_key(manifest, raw)
        if key not in keys:
            continue
        with where(f"recipe {key}"):
            hex_id(raw)
            require(key not in observed, "multiple contributors or device variants")
            spec = manifest["recipes"][key]
            require(k["pso_kind"] == spec["kind"], "recipe kind mismatch")
            stages = {s: hex_id(h) for s, h in obj(k["stages"]).items() if h is not None}
            require(set(stages) == set(spec["inputs"]), "missing or unexpected linked stage")
            # Old reports have no producer field. Always check the saved artifact.
            producers = k.get("stage_producers")
            if producers is not None:
                producers = {s: p for s, p in obj(producers).items() if p is not None}
                require(set(producers) == set(stages), "missing or unexpected stage producer")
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
                "key": k,
                "contrib_id": integer(row["contrib_id"], "contrib_id", 1),
                "device_key": hex_id(k["device_key"]),
                "stages": stages,
                "producers": producers or {},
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


def checked_attribution(doc, report, manifest, keys, scene):
    rows = attribute(report, manifest, keys)
    check_samples(doc, manifest, rows)
    check_join(doc, report["join"], manifest, rows, scene)
    return rows


def inspect_contributors(doc, report, manifest):
    """Explain missing attribution before a study. No independent speed decisions."""
    join = report["join"]
    if join is not None:
        require(join["manifest"] == manifest["manifest"], "joined manifest differs from inventory")
    report["manifest"] = manifest["manifest"]
    issues = {}
    for row in report["contributors"]:
        raw = row["key"]["portable_recipe_key"]
        key = row["policy_key"] = policy_key(manifest, raw)
        excluded = row["excluded_kind"] = manifest["excluded"].get(raw)
        if key is None:
            row["attribution_error"] = f"excluded {excluded}" if excluded else "no matching recipe"
            continue
        if key not in issues:
            try:
                checked_attribution(doc, report, manifest, [key], join["scene"] if join else None)
                issues[key] = None
            except (ValueError, KeyError, TypeError, OverflowError) as error:
                issues[key] = str(error)
        row["attribution_error"] = issues[key]
