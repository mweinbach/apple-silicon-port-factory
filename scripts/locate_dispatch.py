#!/usr/bin/env python3
"""Locate exact replay differences in a matching offline snapshot inventory."""

import argparse
import json
from pathlib import Path
import re
import sys

from check_dispatches import require, validate_result


# PFCDSP v1 limits the explicit retention request separately from the
# number of relocations after compressing omitted ranges.
MAX_SUBSET_REGISTERS = 65_536
MAX_BINDINGS = 2 * MAX_SUBSET_REGISTERS


def unsigned(value, minimum=0):
    require(type(value) is int and minimum <= value <= 2**64 - 1, "invalid integer in inventory")
    return value


def hash128(value):
    require(isinstance(value, str) and re.fullmatch("[0-9a-f]{32}", value), "invalid 128-bit identifier")
    return value


def locate(image, offset):
    """Walk packed mip rows. Never use the staging-buffer pitch."""
    size = unsigned(image["bytes"], 1)
    require(unsigned(offset) < size, "offset outside resource")
    layout = image["packed_layout"]
    desc = image["desc"]
    width = unsigned(desc["width"], 1)
    dimension = unsigned(desc["dimension"], 1)
    if layout["kind"] == "buffer":
        require(dimension == 1 and width == size, "invalid buffer size or dimension")
        return dict(kind="buffer", byte=offset)
    require(layout["kind"] == "texture" and dimension in (2, 3, 4), "invalid texture dimension")
    bw, bh = (unsigned(layout[name], 1) for name in ("block_width", "block_height"))
    array = unsigned(layout["array_size"], 1)
    layers = unsigned(desc["depth_or_array_size"], 1)
    height = unsigned(desc["height"], 1)
    volume = dimension == 4
    require(array == (1 if volume else layers), "invalid slice count")
    depth = layers if volume else 1
    levels = unsigned(desc["mip_levels"]) or max(width, height, depth).bit_length()
    require(1 <= levels <= max(width, height, depth).bit_length(), "invalid mip count")
    start, location = 0, None
    planes = layout["planes"]
    require(isinstance(planes, list) and planes, "missing planes")
    for p, plane in enumerate(planes):
        require(unsigned(plane["offset"]) == start, "discontinuous planes")
        stride = unsigned(plane["slice_bytes"], 1)
        layer, in_slice = divmod(offset - start, stride)
        mips = plane["mips"]
        require(isinstance(mips, list) and len(mips) == levels, "missing mip")
        cursor = 0
        for mip, level in enumerate(mips):
            require(unsigned(level["offset"]) == cursor, "discontinuous mip data")
            row_bytes, rows, z_count, block = (
                unsigned(level[key], 1) for key in ("row_bytes", "rows", "depth", "block_bytes")
            )
            width_mip, height_mip = max(width >> mip, 1), max(height >> mip, 1)
            require(row_bytes == ((width_mip + bw - 1) // bw) * block
                    and rows == (height_mip + bh - 1) // bh and z_count == max(depth >> mip, 1),
                    "mip extent disagrees with row layout")
            end = cursor + row_bytes * rows * z_count
            if 0 <= layer < array and cursor <= in_slice < end:
                row, in_row = divmod(in_slice - cursor, row_bytes)
                z, block_y = divmod(row, rows)
                block_x, byte = divmod(in_row, block)
                x, y = block_x * bw, block_y * bh
                location = dict(
                    kind="texture", plane=p, array_slice=layer, mip=mip, z=z, x=x, y=y,
                    block_width=min(bw, width_mip - x), block_height=min(bh, height_mip - y),
                    byte_in_block=byte, plane_format=unsigned(level["format"]),
                )
            cursor = end
        require(cursor == stride, "wrong bytes per slice")
        start += array * stride
    require(start == size and location is not None, "wrong packed extent")
    return location


def references(bindings, count):
    refs = [[] for _ in range(count)]
    for i, row in enumerate(bindings):
        require(unsigned(row["id"]) == i, "invalid binding order")
        binding = row["binding"]
        kind = binding["kind"]
        if kind not in ("texture", "buffer", "root"):
            require(kind in {
                "embedded", "zero_fixed_srv", "null_other_srv", "omitted_textures",
                "unwritten_texture", "null_texture_srv", "null_fixed_texture_srv",
                "null_texture_uav", "unwritten_raw", "null_buffer_srv", "sampler",
            } and "resource" not in binding, "unrecognized binding")
            continue
        require(row["class"] in ("srv", "uav", "cbv"), "unexpected resource class")
        targets = [(kind, binding["resource"])]
        if kind == "buffer" and binding["texture"] is not None:
            targets.append(("buffer_texture", binding["texture"]["resource"]))
        for role, resource in targets:
            require(unsigned(resource) < count, "invalid resource reference")
            refs[resource].append(dict(
                binding=i, role=role, register_class=row["class"], space=unsigned(row["space"]),
                register=unsigned(row["register"]), psv_kind=unsigned(row["psv_kind"]),
            ))
    return refs


def same_capture(inventory, report, schema="dispatch-comparison.v1"):
    require(inventory["schema"] == "dispatch-inspection.v1" and inventory["status"] == "inspected"
            and inventory["executed"] is False, "requires a complete unexecuted inspection")
    require(report["schema"] == schema, "unexpected comparison schema")
    checksum = hash128(inventory["snapshot_checksum"])
    require(checksum == report["snapshot_checksum"] and inventory["capture"] == report["capture"],
            "inspection and comparison identify different captures")
    return checksum


def omitted_texture(inventory, report):
    """Explain only a proven gap in a guarded texture capture. Preserve the error."""
    checksum = same_capture(inventory, report)
    capture = report["capture"]
    require(report["status"] == "error" and report["mode"] == "native"
            and capture["guarded_native_required"] is True and report["recorded_skipped"] is True
            and report["recorded"] is None and report["candidate"] is None,
            "expected an indexed native refusal without a readback")
    artifact = report["candidate_artifact"]
    require(artifact["producer"] == "native-dxil", "expected a native DXIL artifact")
    key = hash128(artifact["key"])
    fault = re.fullmatch(
        rf"native DXIL: native compute {key} rejected indexed texture SRV t([0-9]+) "
        r"space ([0-9]+), table slot ([0-9]+): no tracked compatible write", report["error"]
    )
    require(fault, "expected a specific indexed texture table fault for this artifact")
    reg, space, slot = map(int, fault.groups())
    require(max(reg, space) < 2**32 and slot < 2**20, "invalid fault coordinates")

    # The register, root table offset and captured heap index use different origins.
    # Only a single Texture2D array can be recorded with subset spans in PFCDSP v1.
    count = unsigned(capture["omitted_texture_slots"], 1)
    bindings = inventory["bindings"]
    gaps = [b for b in bindings if b["binding"]["kind"] == "omitted_textures"]
    require(gaps, "no explicitly omitted texture runs")
    first = unsigned(gaps[0]["first_register"])
    length = unsigned(gaps[0]["count"], 2)
    end = first + length
    require(first <= reg < end <= 2**32, "fault is outside the recorded array")
    expected, total, mapping, result = first, 0, None, None
    for i, row in enumerate(bindings):
        require(unsigned(row["id"]) == i, "invalid binding order")
        binding = row["binding"]
        gap = binding["kind"] == "omitted_textures"
        if row["class"] != "srv" or unsigned(row["space"]) != space:
            require(not gap, "omission outside the rejected register space")
            continue
        start = unsigned(row["register"])
        if unsigned(row["first_register"]) != first:
            require(not gap and not first <= start < end, "inconsistent declaration")
            continue
        source = row["source"]
        require(unsigned(row["count"]) == length and start == expected
                and unsigned(row["psv_type"]) == 3 and unsigned(row["psv_kind"]) == 2
                and source["kind"] == "table", "expected a contiguous Texture2D array")
        offset = unsigned(source["offset"])
        index = unsigned(row["heap_index"])
        span = unsigned(binding["count"], 1) if gap else 1
        require(index >= offset >= start - first and index + span <= 2**20
                and start + span <= end, "invalid table or heap bounds")
        origin = (unsigned(source["parameter"]), offset - (start - first), index - offset)
        if mapping is None:
            mapping = origin
        require(mapping == origin, "inconsistent root table or heap base")
        if gap:
            require(set(binding) == {"kind", "count"}, "omitted run carries a descriptor")
            total += span
            if start <= reg < start + span:
                require(offset + reg - start == slot, "fault and table slot disagree")
                result = dict(space=space, register=reg, first_register=first, count=length,
                              parameter=origin[0], table_slot=slot, heap_index=index + reg - start,
                              binding=i, omitted_start=start, omitted_count=span)
        else:
            require(binding["kind"] in ("texture", "unwritten_texture", "null_texture_srv"),
                    "unexpected Texture2D array binding")
        expected += span
    require(expected == end and total == count, "incomplete or inconsistent recorded array")
    require(result is not None, "rejected register was not explicitly omitted")
    return dict(schema="dispatch-omission.v1", comparison_status="error", error=report["error"],
                snapshot_checksum=checksum, capture=capture, omitted=result)


def plan_texture_recapture(inventory, report, requested_range=None):
    """Keep the proven selection separate from optional candidates for a new capture."""
    failure = omitted_texture(inventory, report)
    gap = failure["omitted"]
    rows = inventory["bindings"]
    require(len(rows) <= MAX_BINDINGS, "too many bindings in inspection")
    references(rows, len(inventory["resources"]))
    retained = [row["register"] for row in rows
                if row["class"] == "srv" and row["space"] == gap["space"]
                and row["first_register"] == gap["first_register"]
                and row["binding"]["kind"] != "omitted_textures"]
    require(len(retained) + failure["capture"]["omitted_texture_slots"] == gap["count"],
            "inconsistent retained register count")
    reg = gap["register"]
    keep = set(retained) | {reg}
    first = gap["first_register"]
    end = first + gap["count"]
    plan = dict(added_register=reg, previously_retained=len(retained))
    if requested_range is not None:
        start, count, stride = requested_range
        require(first <= unsigned(start) < end and unsigned(count, 1) <= MAX_SUBSET_REGISTERS
                and unsigned(stride, 1) < 2**32, "invalid texture register range")
        last = start + (count - 1) * stride
        require(last < end, "requested register outside the rejected array")
        previous = len(keep)
        keep.update(range(start, last + 1, stride))
        plan["requested_range"] = dict(start=start, count=count, stride=stride,
                                       additional_registers=len(keep) - previous)
    require(len(keep) <= MAX_SUBSET_REGISTERS, "recapture exceeds texture subset limit")

    # Replay the recorder's run encoding without expanding the original array.
    # Every other declaration keeps its old cost, including physical aliases.
    registers = sorted(keep)
    cursor = first
    runs = 0
    for register in registers:
        runs += int(cursor < register)
        cursor = register + 1
    runs += int(cursor < end)
    old_runs = sum(row["binding"]["kind"] == "omitted_textures" for row in rows)
    projected = len(rows) - len(retained) - old_runs + len(registers) + runs
    require(projected <= MAX_BINDINGS, "recapture exceeds binding limit")
    plan["projected_bindings"] = projected
    plan["texture_subset"] = f'{gap["space"]}:{first}=' + ",".join(map(str, registers))
    return dict(failure, schema="dispatch-recapture-plan.v1", executed=False, recapture=plan)


def comparison_sides(inventory, report):
    require(report["status"] in ("match", "mismatch") and report["error"] is None,
            "requires a completed comparison")
    recorded, candidate = report["recorded"], report["candidate"]
    require((recorded is None) is report["recorded_skipped"]
            and report["recorded_skipped"] is report["capture"]["guarded_native_required"],
            "inconsistent reference selection")
    require(candidate is not None or (report["mode"] == "recorded" and recorded is not None)
            or (recorded is not None and recorded["matched"] is False),
            "missing comparison")
    images = inventory["resources"]
    require(isinstance(images, list) and images, "missing resources")
    refs = references(inventory["bindings"], len(images))
    sides = {}
    for side, result in (("recorded", recorded), ("candidate", candidate)):
        if result is None:
            continue
        validate_result(result)
        require(len(images) == len(result["resources"]), "resource count changed")
        differences = []
        for i, (image, row) in enumerate(zip(images, result["resources"])):
            require(unsigned(image["id"]) == i and unsigned(image["bytes"], 1) == row["bytes"]
                    and unsigned(image["changed_in_capture"]) == row["changed_in_capture"],
                    "saved image and readback layout disagree")
            after = hash128(image["after_hash"])
            before = hash128(image["before_hash"])
            require((after == before) == (image["changed_in_capture"] == 0),
                    "saved image hashes disagree with change count")
            require((after == row["actual_hash"]) == (row["mismatches"] == 0),
                    "saved output and readback hashes disagree with verdict")
            first = row["first"]
            location = locate(image, first["offset"] if first else 0)
            if first:
                differences.append(dict(
                    id=i, first=first, first_location=location, bindings=refs[i],
                    mismatches=row["mismatches"], byte_outcomes=row.get("byte_outcomes"),
                ))
        sides[side] = dict(matched=result["matched"], total_mismatches=result["total_mismatches"],
                           differing_resources=differences)
    return sides


def explain(inventory, report):
    checksum = same_capture(inventory, report)
    sides = comparison_sides(inventory, report)
    require(sides and (report["status"] == "match") == all(x["matched"] for x in sides.values()),
            "comparison status contradicts resource results")
    return dict(schema="dispatch-locations.v1", comparison_status=report["status"],
                snapshot_checksum=checksum, capture=report["capture"], sides=sides)


def drift_locations(drift, inventory, refs, initial, mismatches):
    """Check all counters and visible byte witnesses before reporting coordinates."""
    images = inventory["resources"]
    count = unsigned(drift["bytes"])
    changed = unsigned(drift["resources"])
    omitted = unsigned(drift["omitted_details"])
    details = drift["details"]
    require(isinstance(details, list) and len(details) == min(changed, 64)
            and len(details) + omitted == changed <= len(images), "invalid detail count")
    total = initial["retained_bytes"]
    expected = initial["total_mismatches"]
    require(abs(expected - mismatches) <= count <= min(total, expected + mismatches),
            "impossible byte drift")
    locations = []
    last = -1
    shown = 0
    for item in details:
        i = unsigned(item["id"])
        require(last < i < len(images), "out-of-order resource ID")
        last = i
        image, row = images[i], initial["resources"][i]
        n = unsigned(item["bytes"], 1)
        extent, first = item["extent"], item["first"]
        start, end = unsigned(extent["start"]), unsigned(extent["end"], 1)
        runs = unsigned(extent["runs"], 1)
        require(start == unsigned(first["offset"]) and end <= image["bytes"]
                and n <= end - start and runs <= min(n, end - start - n + 1)
                and (runs == 1) == (n == end - start), "inconsistent drift extent")
        a, b = unsigned(first["initial"]), unsigned(first["actual"])
        require(a != b and max(a, b) <= 255, "invalid differing bytes")
        previous = row["first"]
        if previous and previous["offset"] == start:
            require(previous["actual"] == a, "first execution byte disagrees")
        actual = hash128(item["actual_hash"])
        initial_count = row["mismatches"]
        changed_count = unsigned(item["mismatches_vs_capture"])
        require(actual != row["actual_hash"]
                and (actual == image["after_hash"]) == (changed_count == 0)
                and abs(initial_count - changed_count) <= n <= initial_count + changed_count
                and changed_count <= image["bytes"], "invalid resource drift")
        expected += changed_count - initial_count
        shown += n
        locations.append(dict(item, first_location=locate(image, start), bindings=refs[i]))
    if omitted:
        require(last + omitted < len(images) and shown + omitted <= count
                and count <= shown + sum(r["bytes"] for r in images[last + 1:])
                and abs(expected - mismatches) <= count - shown, "invalid omitted drift")
    else:
        require(count == shown and mismatches == expected, "inconsistent drift totals")
    return dict(drift, details=locations)


def repeated_locations(inventory, report):
    checksum = same_capture(inventory, report, "dispatch-repetitions.v1")
    first = comparison_sides(inventory, report)
    mode = report["mode"]
    require(mode in ("recorded", "native", "native-unoptimized")
            and ("candidate" in first) == (mode != "recorded")
            and (mode == "native" or not report["recorded_skipped"]), "invalid replay mode")
    series = report["repetitions"]
    n = unsigned(series["requested"], 2)
    require(n <= 32, "too many repetitions")
    refs = references(inventory["bindings"], len(inventory["resources"]))
    output = {}
    for role in ("recorded", "candidate"):
        group = series[role]
        if role not in first:
            require(group is None, "unexpected execution")
            continue
        require(group["complete"] is True and isinstance(group["runs"], list)
                and len(group["runs"]) == n, "incomplete executions")
        stable = passed = True
        initial = report[role]
        runs = []
        for index, run in enumerate(group["runs"], 1):
            count = unsigned(run["mismatches"])
            require(index == unsigned(run["index"]) and count <= initial["retained_bytes"]
                    and run["matches_capture"] is (count == 0), "inconsistent execution")
            passed &= count == 0
            drift = run["drift_from_first"]
            if index == 1:
                require(drift is None and count == initial["total_mismatches"],
                        "wrong initial execution")
            else:
                drift = drift_locations(drift, inventory, refs, initial, count)
                stable &= drift["bytes"] == 0
            runs.append(dict(run, drift_from_first=drift))
        require(group["stable"] is stable and group["matches_capture"] is passed,
                "inconsistent repetition verdict")
        output[role] = dict(first=first[role], stable=stable, matches_capture=passed, runs=runs)
    require((report["status"] == "match") == all(x["matches_capture"] for x in output.values()),
            "comparison status contradicts repetitions")
    return dict(schema="dispatch-repetition-locations.v1", comparison_status=report["status"],
                snapshot_checksum=checksum, capture=report["capture"], sides=output)


def register_number(text):
    if not re.fullmatch(r"[0-9]{1,10}", text) or int(text) >= 2**32:
        raise argparse.ArgumentTypeError("expected a decimal u32")
    return int(text)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("inventory", type=Path, help="d3d12-replay --dispatch FILE --inspect --json")
    parser.add_argument("report", type=Path, help="comparison JSON for the same capture")
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--omitted-texture", action="store_true",
                       help="locate a native guard error inside an explicitly omitted Texture2D run")
    group.add_argument("--plan-texture-recapture", action="store_true",
                       help="suggest a fresh texture subset for a proven omission and keep exit 1")
    group.add_argument("--repetitions", action="store_true",
                       help="locate differences between completed executions of --repeat N")
    parser.add_argument("--retain-texture-range", type=register_number, action="append", nargs=3,
                        metavar=("START", "COUNT", "STRIDE"),
                        help="also request one arithmetic progression of absolute shader registers "
                             "in the rejected array with --plan-texture-recapture")
    args = parser.parse_args()
    if args.retain_texture_range and (not args.plan_texture_recapture or len(args.retain_texture_range) != 1):
        parser.error("--retain-texture-range needs --plan-texture-recapture and may appear only once")
    try:
        inventory = json.loads(args.inventory.read_bytes())
        report = json.loads(args.report.read_bytes())
        if args.plan_texture_recapture:
            requested = args.retain_texture_range[0] if args.retain_texture_range else None
            result = plan_texture_recapture(inventory, report, requested)
        elif args.repetitions:
            result = repeated_locations(inventory, report)
        elif args.omitted_texture:
            result = omitted_texture(inventory, report)
        else:
            result = explain(inventory, report)
    except (OSError, ValueError, KeyError, TypeError, AttributeError) as exc:
        parser.error(str(exc))
    print(json.dumps(result, indent=2, sort_keys=True))
    return int(result["comparison_status"] != "match")


if __name__ == "__main__":
    sys.exit(main())
