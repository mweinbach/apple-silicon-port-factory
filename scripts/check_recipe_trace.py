#!/usr/bin/env python3
"""Check selected Direct3D recipe tickets in one process log, without launching a game."""

import argparse
from collections import Counter
from dataclasses import dataclass, field
import hashlib
import json
from pathlib import Path
import re
import sys

# Mirror recipe_trace::identity and PipelineStages::named. A missing producer
# is useful diagnostic data but cannot establish all-native command execution.
STAGES = {"vs", "ps", "cs", "gs", "hs", "ds", "as", "ms"}
LAYOUTS = {
    "graphics": ({"vs"}, {"ps"}),
    "compute": ({"cs"}, set()),
    "geometry": ({"vs", "gs"}, {"ps"}),
    "tessellation": ({"vs", "hs", "ds"}, {"gs", "ps"}),
    "mesh": ({"ms"}, {"as", "ps"}),
}
NATIVE = {"native-dxil", "native-dxbc", "native-sm1-3"}
PRODUCERS = NATIVE | {"-", "unrecorded", "msc", "naga", "msl", "metallib"}
KEY = re.compile(r"[0-9a-f]{32}")
BOOLEAN = {"true", "false"}
TRACE = b"recipe trace "
HEADER = "enabled keys="
REFUSAL = b"invalid inactive depth/stencil view"
SUBMISSION = "submit_frame queue queue_kind ordinal cb draws dispatches icbs".split()
LIMIT = 4 * 1024 * 1024


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def selection(text):
    keys = [k.strip().lower() for k in text.split(",")]
    require(all(KEY.fullmatch(k) for k in keys), "expected comma-separated 32-digit hex keys")
    require(len(set(keys)) == len(keys), "duplicate recipe key")
    return keys


def unique_object(pairs):
    result = dict(pairs)
    require(len(result) == len(pairs), "duplicate key in pipeline report")
    return result


def plan_for(raw, keys):
    """Select primary keys from a trusted d3d12-replay --pipeline-keys report."""
    doc = json.loads(raw, object_pairs_hook=unique_object)
    require(isinstance(doc, dict) and type(doc.get("schema_version")) is int
            and doc["schema_version"] == 1, "unsupported pipeline report")
    ns = doc.get("namespace")
    require(isinstance(ns, str) and ns, "missing pipeline namespace")
    for field in ("unique_recipes", "manifest_records", "pipeline_requests", "unique_pipelines"):
        require(type(doc.get(field)) is int and doc[field] > 0, f"invalid {field}")
    items = doc.get("recipes")
    require(isinstance(items, list) and len(items) == doc["unique_recipes"] <= doc["manifest_records"],
            "pipeline report recipe counts disagree")
    indexed = "device_index" in doc
    if indexed:
        idx = doc["device_index"]
        require(isinstance(idx, dict) and type(idx.get("missing_unique")) is int
                and idx["missing_unique"] == 0, "incomplete device index")
    plans, unique = {}, set()
    requests = 0
    for item in items:
        require(isinstance(item, dict) and isinstance(item.get("pipelines"), list)
                and item["pipelines"], "missing recipe pipelines")
        key, kind = item.get("recipe"), item.get("kind")
        require(isinstance(key, str) and KEY.fullmatch(key) and key not in plans,
                "invalid or duplicate recipe")
        require(isinstance(kind, str) and kind, "invalid recipe kind")
        for p in item["pipelines"]:
            require(isinstance(p, dict) and p.get("kind") in ("render", "compute")
                    and isinstance(p.get("key"), str) and KEY.fullmatch(p["key"]), "invalid device key")
            require(("indexed" in p) == indexed and (not indexed or p["indexed"] is True),
                    "missing or inconsistent index membership")
            unique.add((p["kind"], p["key"]))
            requests += 1
        # Companions may use other device keys. A companion alone cannot
        # establish a complete command for the primary pipeline.
        primary = item["pipelines"][0]
        if key in keys:
            require(kind in LAYOUTS and primary["kind"] == ("compute" if kind == "compute" else "render"),
                    "unsupported primary pipeline kind")
        plans[key] = dict(kind=kind, device=primary["key"])
    require(len(unique) == doc["unique_pipelines"] and requests == doc["pipeline_requests"],
            "pipeline report key counts disagree")
    require(all(k in plans for k in keys), "requested recipe absent from pipeline report")
    return dict(sha256=hashlib.sha256(raw).hexdigest(), namespace=ns,
                primary={k: plans[k] for k in keys})


def number(value, field, minimum=0, bits=64):
    require(re.fullmatch(r"0|[1-9][0-9]{0,19}", value), f"invalid {field}")
    n = int(value)
    require(minimum <= n < (1 << bits), f"{field} out of range")
    return n


def take(row, field):
    require(field in row, f"missing {field}")
    return row.pop(field)


def identity(row):
    for field in ("recipe", "device"):
        require(KEY.fullmatch(row.get(field, "")), f"missing or invalid {field} key")
    number(row.get("pso", ""), "pso", 1)
    kind = row.get("kind")
    require(kind in LAYOUTS, "unknown pipeline kind")
    require(row.get("icb_variant") in BOOLEAN, "invalid ICB variant")
    stages = STAGES.intersection(row)
    required, optional = LAYOUTS[kind]
    require(required <= stages <= required | optional, "wrong stages for pipeline kind")
    fields = {"recipe", "device", "pso", "kind", "icb_variant"}
    for stage in stages:
        require(KEY.fullmatch(row[stage]), f"invalid {stage} key")
        require(row.get(stage + "_producer") in PRODUCERS, f"invalid {stage} producer")
        fields.update((stage, stage + "_producer"))
    require(row.keys() == fields, "unexpected identity field")
    return row


def submission(row):
    data = {k: take(row, k) for k in SUBMISSION}
    number(data["submit_frame"], "submit_frame", 1)
    for k in ("draws", "dispatches", "icbs"):
        number(data[k], k)
    number(data["ordinal"], "ordinal", bits=32)
    for k in ("cb", "queue"):
        require(re.fullmatch(r"0x[0-9a-f]{1,16}", data[k]) and int(data[k], 16), f"invalid {k}")
    compute = row.get("kind") == "compute"
    require(data["queue_kind"] in ({"Direct", "Compute"} if compute else {"Direct"}),
            "unexpected command queue")
    draws, dispatches, icbs = (int(data[k]) for k in ("draws", "dispatches", "icbs"))
    if compute:
        require(dispatches and not (draws or icbs), "invalid compute counts")
    else:
        require((draws or icbs) and not dispatches, "invalid graphics counts")
    return data


# Mirror CommandList::depth_diagnostic. The descriptor history is optional
# and can contain nested frame/list fields. Only the fixed suffix describes
# the current binding and the last encoder. Never log process addresses.
TARGET_VIEW = (r"TargetView \{ resource: [0-9]+, format: [0-9]+, mip: [0-9]+, plane: [0-9]+, "
               r"first_slice: [0-9]+, slices: [0-9]+, ty: [0-9]+, flags: [0-9]+ \}")
OPTIONAL_VIEW = rf"(?:None|Some\({TARGET_VIEW}\))"
DEPTH_MODE = (r"(?:Other|Unused|TestOnly|Writes \{ depth: (?:true|false), "
              r"stencil: (?:true|false) \})")
DEPTH_FIELDS = ("current_depth_binding", "bound_dsv", "rtvs", "pending_clears",
                "discarded", "last_draw_pass", "pass_open")
DEPTH_KEY = re.compile(r" (" + "|".join(DEPTH_FIELDS) + r")=")
PASS = re.compile(
    rf"\[source={OPTIONAL_VIEW} transient=(?:true|false) layers=[0-9]+ "
    r"depth=\[([^\[\]]+)\] stencil=\[([^\[\]]+)\]"
    r"(.*)\]"
)
ACTIONS = r"(DontCare|Load|Clear|other)/(?:DontCare|Store|other) format=[0-9]+ mip=[0-9]+ slice=[0-9]+"
SCALAR = r"(?:NaN|-?(?:inf|[0-9]+(?:\.[0-9]+)?(?:e[+-]?[0-9]+)?))"
ACTION = re.compile(rf"{ACTIONS}(?: clear=({SCALAR}))?")
COLOR = re.compile(
    rf" color([0-7])=\[{ACTIONS}(?: clear=(\[{SCALAR}(?:, {SCALAR}){{3}}\]))? plane=[0-9]+\]"
)


def check_depth_fields(text, close):
    pieces = DEPTH_KEY.split(text)
    require(tuple(pieces[1::2]) == DEPTH_FIELDS, "missing, duplicate or reordered depth fields")
    binding, view, rtvs, pending, discarded, last, opened = pieces[2::2]
    require(binding == "None" or re.fullmatch(rf"Some\(\({DEPTH_MODE}, [0-9]+, [0-9]+\)\)", binding),
            "invalid current depth binding")
    require(re.fullmatch(OPTIONAL_VIEW, view), "invalid bound DSV")
    # These two fields come from list.gfx.dsv in the *same* close call.
    # An earlier recording or the last encoder can have a different DSV.
    require(close is None or close == view, "final close DSV differs from final bound DSV")
    require(re.fullmatch(rf"\[(?:{TARGET_VIEW}(?:, {TARGET_VIEW})*)?\]", rtvs),
            "invalid render target list")
    require(pending.startswith("[") and pending.endswith("]"), "invalid pending clear list")
    require(discarded in BOOLEAN and opened in BOOLEAN, "invalid discard or pass flag")
    if last == "[none]":
        return
    previous = PASS.fullmatch(last)
    require(previous, "missing depth or stencil actions")
    for action in previous.groups()[:2]:
        if action != "none":
            match = ACTION.fullmatch(action)
            require(match and (match[1] == "Clear") == bool(match[2]), "invalid attachment action")
    colors = previous[3]
    slot = -1
    pos = 0
    while pos < len(colors):
        match = COLOR.match(colors, pos)
        require(match and int(match[1]) > slot and (match[2] == "Clear") == bool(match[3]),
                "invalid color attachment action")
        pos, slot = match.end(), int(match[1])


def depth_row(text, ticket, final):
    # depth_diagnostic() can repeat names like frame= and list= in the
    # embedded history. Never let that suffix supply a ticket or identity.
    view = None
    if final:
        view, marker, text = text.partition(" [frame=")
        require(marker and (view == "None" or (view.startswith("Some(") and view.endswith(")")))
                and text.endswith("]"), "invalid final depth binding")
        text = "frame=" + text[:-1]
    match = re.match(r"frame=([0-9]+) recorded_tickets=\[([0-9]+(?:, [0-9]+)*)\] ", text)
    require(match, "incomplete depth diagnostic")
    check_depth_fields(text[match.end() - 1:], view)
    require(not re.search(r"\b(?:event|recipe|ticket|recorded_tickets)=", text[match.end():]),
            "duplicate depth diagnostic identity")
    number(match[1], "diagnostic frame", 1)
    ids = [number(value, "recorded ticket", 1) for value in match[2].split(", ")]
    require(ticket is not None and number(ticket, "ticket", 1) in ids,
            "diagnostic ticket list disagrees")
    require(all(a < b for a, b in zip(ids, ids[1:])), "invalid contributor order")
    return ids, hashlib.sha256(text.encode()).hexdigest() if final else None


def parse(text):
    suffix = None
    if text.startswith("event=attachments "):
        text, marker, detail = text.partition(" frame=")
        if marker:
            suffix = "frame=" + detail
    elif text.startswith("event=final_bindings "):
        text, _, suffix = text.partition(" final_close_dsv=")
    row = {}
    for token in text.split():
        field, sep, value = token.partition("=")
        require(sep and field and value and field not in row, "invalid or duplicate trace field")
        row[field] = value
    event = take(row, "event")
    diagnostic = None
    if event in {"attachments", "final_bindings"}:
        require(suffix, "missing depth diagnostic")
        diagnostic = depth_row(suffix, row.get("ticket"), event == "final_bindings")
    return event, row, diagnostic


@dataclass
class Recording:
    # pt_record_work appends a ticket immediately before its initial
    # diagnostic. final_bindings snapshots the entire list once for all
    # contributors. Other command lists may interleave between those rows.
    members: list
    close_digest: str = None
    closed: int = 0
    submission_id: tuple = None
    commit_shape: bytes = None
    completed: int = 0
    work: Counter = field(default_factory=Counter)

    @classmethod
    def attach(cls, ticket, ids, opened):
        require(ids[-1] == ticket, "new ticket is not the last recorded contributor")
        if len(ids) == 1:
            return cls([ticket])
        first = opened.get(ids[0])
        group = first and first.recording
        require(group and not group.closed and group.members == ids[:-1],
                "inconsistent recording ticket history")
        group.members.append(ticket)
        return group

    def close(self, ids, digest):
        require(ids == self.members, "final ticket list differs from recording")
        require(self.close_digest in (None, digest), "final binding snapshots disagree")
        self.close_digest = digest
        self.closed += 1

    def admit(self, data):
        # One Pending::admitted call supplies a common queue and command buffer.
        # Counts belong to each contributor and can differ within the list.
        identity = tuple(data[key] for key in ("submit_frame", "queue", "queue_kind", "ordinal", "cb"))
        require(self.submission_id in (None, identity), "contributors disagree on submission")
        self.submission_id = identity

    def complete(self, data, shape):
        require(self.commit_shape in (None, shape), "contributors disagree on commit parts")
        self.commit_shape = shape
        self.completed += 1
        for key in ("draws", "dispatches", "icbs"):
            self.work[key] += int(data[key])


@dataclass
class Ticket:
    pipeline: dict
    frame: int
    lines: dict
    physical: dict = None
    parts: int = 0
    buffers: int = 0
    recording: Recording = None
    commit_sizes: object = field(default=None, repr=False)

    def advance(self, event, row, line, depth, diagnostic, ticket, opened):
        require(event == "commit_attempt" or event not in self.lines, f"repeated {event}")
        if event in {"attachments", "final_bindings"}:
            require(not self.physical, "depth diagnostic after admission")
            if event == "attachments":
                require(not row, "extra attachment field")
                self.recording = Recording.attach(ticket, diagnostic[0], opened)
                self.lines[event] = line
                return
            require("attachments" in self.lines, "missing initial attachments")
        frame = number(take(row, "record_frame"), "record_frame", 1)
        require(frame == self.frame, "recording frame changed")
        physical = None
        buffers = 0
        if event == "admitted":
            require(take(row, "feedback") == "true", "Metal feedback unavailable")
            if depth or "attachments" in self.lines:
                require("final_bindings" in self.lines, "missing final bindings")
                require(self.recording.closed == len(self.recording.members),
                        "admission before all final binding snapshots")
            physical = submission(row)
        elif event in {"commit_attempt", "metal_complete"}:
            require(self.physical and self.physical == submission(row), "missing or changed admission")
            if event == "commit_attempt":
                require(number(take(row, "part"), "part") == self.parts, "missing or repeated part")
                buffers = number(take(row, "buffers"), "buffers", 1)
            else:
                require(self.parts, "completion without commit attempt")
                require(take(row, "success") == "true", "negative Metal completion")
        else:
            require(event == "final_bindings", "unknown ticket event")
        require(identity(row) == self.pipeline, "pipeline identity changed")
        if event == "final_bindings":
            self.recording.close(*diagnostic)
        if physical:
            if self.recording:
                self.recording.admit(physical)
                if len(self.recording.members) > 1:
                    self.commit_sizes = hashlib.sha256()
            self.physical = physical
        if event == "metal_complete" and self.recording:
            shape = self.commit_sizes.digest() if self.commit_sizes else b""
            self.recording.complete(self.physical, shape)
        if buffers:
            if self.commit_sizes:
                self.commit_sizes.update(buffers.to_bytes(8, "little"))
            self.parts += 1
            self.buffers += buffers
        self.lines.setdefault(event, line)

    def example(self, ticket):
        # Addresses are compared above and omitted from the report.
        return dict(ticket=ticket, lines=self.lines, pipeline=self.pipeline, record_frame=self.frame,
                    submission={k: v for k, v in self.physical.items() if k not in ("cb", "queue")},
                    parts=self.parts, buffers_across_parts=self.buffers)


def audit(stream, keys, stage=None, depth=False, plan=None):
    """Accept one file only. Never join tickets across runs or log rotations."""
    require(keys and len(keys) == len(set(keys)) and all(KEY.fullmatch(k) for k in keys),
            "invalid recipe selection")
    require(stage is None or stage in STAGES, "invalid required stage")
    digest = hashlib.sha256()
    # Discard completed rows immediately. Retain each ticket number to detect
    # duplicate recordings even when callbacks are arbitrarily interleaved.
    opened = {}
    seen = set()
    recipes = {k: dict(ready=0, prewarm=0, recorded=0, recorded_only=0, admitted=0,
                       incomplete=0, metal_complete=0, native_complete=0,
                       native_by_device={}, different_primary=0) for k in keys}
    filters, errors, refusals = [], [], []
    events = Counter()
    recordings = dict(identified=0, admitted=0, metal_complete=0, draws=0, dispatches=0, icbs=0)
    lines = error_count = 0
    for raw in iter(lambda: stream.readline(LIMIT + 1), b""):
        lines += 1
        require(len(raw) <= LIMIT, f"line {lines} exceeds {LIMIT} bytes")
        digest.update(raw)
        if REFUSAL in raw:
            refusals.append(lines)
        if TRACE not in raw:
            continue
        try:
            prefix, _, body = raw.rstrip(b"\r\n").partition(TRACE)
            require(not prefix or (prefix.startswith(b"[") and prefix.endswith(b" d3d] ")),
                    "unexpected trace prefix")
            require(TRACE not in body, "multiple trace rows on one line")
            text = body.decode("utf-8")
            require(text.startswith(("event=", HEADER)), "missing trace event header")
            if text.startswith(HEADER):
                require(not filters and not events, "duplicate or late filter header")
                require(set(selection(text[len(HEADER):])) == set(keys), "trace filter differs")
                filters.append(lines)
                continue
            event, row, diagnostic = parse(text)
            if event == "ready":
                number(take(row, "frame"), "frame", 1)
                prewarm = take(row, "prewarm")
                require(prewarm in BOOLEAN, "invalid prewarm flag")
                recipe = identity(row)["recipe"]
                require(recipe in recipes, "unselected recipe")
                recipes[recipe]["ready"] += 1
                recipes[recipe]["prewarm"] += int(prewarm == "true")
            else:
                ticket = take(row, "ticket")
                ticket = number(ticket, "ticket", 1)
                if event == "record":
                    require(ticket not in seen, "duplicate recording ticket")
                    frame = number(take(row, "record_frame"), "record_frame", 1)
                    recipe = identity(row)["recipe"]
                    require(recipe in recipes, "unselected recipe")
                    seen.add(ticket)
                    opened[ticket] = Ticket(row, frame, {"record": lines})
                    recipes[recipe]["recorded"] += 1
                else:
                    require(ticket in opened, "ticket has no open recording")
                    entry = opened[ticket]
                    first_admission = (event == "admitted" and entry.recording is not None
                                       and entry.recording.submission_id is None)
                    entry.advance(event, row, lines, depth, diagnostic, ticket, opened)
                    group = entry.recording
                    if event == "attachments" and len(group.members) == 1:
                        recordings["identified"] += 1
                    if first_admission:
                        recordings["admitted"] += 1
                    if event == "metal_complete" and group and group.completed == len(group.members):
                        recordings["metal_complete"] += 1
                        for key, count in group.work.items():
                            recordings[key] += count
                    report = recipes[entry.pipeline["recipe"]]
                    if event == "admitted":
                        report["admitted"] += 1
                    if event == "metal_complete":
                        del opened[ticket]
                        report["metal_complete"] += 1
                        if plan:
                            expected = plan["primary"][entry.pipeline["recipe"]]
                            if any(entry.pipeline[k] != v for k, v in expected.items()):
                                report["different_primary"] += 1
                        stages = STAGES.intersection(entry.pipeline)
                        if (stage is None or stage in stages) and all(
                            entry.pipeline[s + "_producer"] in NATIVE for s in stages
                        ):
                            report["native_complete"] += 1
                            devices = report["native_by_device"]
                            key = entry.pipeline["device"]
                            devices[key] = devices.get(key, 0) + 1
                            if "first_native" not in report:
                                report["first_native"] = entry.example(ticket)
            events[event] += 1
        except ValueError as exc:
            error_count += 1
            if len(errors) < 30:
                errors.append(dict(line=lines, reason=str(exc)))
    for entry in opened.values():
        report = recipes[entry.pipeline["recipe"]]
        report["incomplete" if entry.physical else "recorded_only"] += 1
    missing = sorted(k for k, v in recipes.items() if not v["native_complete"])
    unconfirmed = any(r["incomplete"] or r["different_primary"] or r["native_complete"] != r["metal_complete"]
                      for r in recipes.values())
    # Without an attachment snapshot, never infer a shared recording from
    # a reused command-buffer address. Unsubmitted recordings may be reset.
    incomplete_lists = recordings["admitted"] != recordings["metal_complete"]
    passed = not (error_count or refusals or missing or unconfirmed or incomplete_lists)
    return dict(schema_version=1, log_sha256=digest.hexdigest(), lines=lines, plan=plan,
                stage=stage, require_attachments=depth, filter_lines=filters,
                events=dict(events), recipes=recipes, attachment_recordings=recordings,
                missing=missing, errors=errors,
                error_count=error_count, inactive_view_lines=refusals, passed=passed,
                scope="Observed native command completions only. Indirect counts, pixel coverage, "
                      "validation outcome and rendering correctness require separate checks.")


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("log", type=Path, help="one private process log")
    parser.add_argument("--keys", required=True, type=selection, help="comma-separated portable recipe keys")
    parser.add_argument("--stage", choices=sorted(STAGES), help="require this stage in credited pipelines")
    parser.add_argument("--require-attachments", action="store_true",
                        help="require complete recording and close attachment diagnostics on each admission")
    parser.add_argument("--pipeline-keys", type=Path, metavar="REPORT",
                        help="check completed commands against a sealed primary pipeline key report")
    args = parser.parse_args()
    try:
        plan = plan_for(args.pipeline_keys.read_bytes(), args.keys) if args.pipeline_keys else None
        with args.log.open("rb") as stream:
            report = audit(stream, args.keys, args.stage, args.require_attachments, plan)
    except (OSError, ValueError, RecursionError) as exc:
        print(f"cannot audit recipe trace: {exc}", file=sys.stderr)
        return 2
    print(json.dumps(report, sort_keys=True, indent=2))
    return 0 if report["passed"] else 1


if __name__ == "__main__":
    sys.exit(main())
