#!/usr/bin/env python3
"""Locate exact replay differences in a matching offline snapshot inventory."""

import argparse
import json
from pathlib import Path
import re
import sys

from check_dispatches import require, validate_result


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


def explain(inventory, report):
    require(inventory["schema"] == "dispatch-inspection.v1" and inventory["status"] == "inspected"
            and inventory["executed"] is False, "requires a complete unexecuted inspection")
    require(report["schema"] == "dispatch-comparison.v1" and report["status"] in ("match", "mismatch")
            and report["error"] is None, "requires a completed comparison")
    checksum = hash128(inventory["snapshot_checksum"])
    require(checksum == report["snapshot_checksum"] and inventory["capture"] == report["capture"],
            "inspection and comparison identify different captures")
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
    require(sides and (report["status"] == "match") == all(x["matched"] for x in sides.values()),
            "comparison status contradicts resource results")
    return dict(schema="dispatch-locations.v1", comparison_status=report["status"],
                snapshot_checksum=checksum, capture=report["capture"], sides=sides)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("inventory", type=Path, help="d3d12-replay --dispatch FILE --inspect --json")
    parser.add_argument("report", type=Path, help="comparison JSON for the same capture")
    args = parser.parse_args()
    try:
        result = explain(json.loads(args.inventory.read_bytes()), json.loads(args.report.read_bytes()))
    except (OSError, ValueError, KeyError, TypeError, AttributeError) as exc:
        parser.error(str(exc))
    print(json.dumps(result, indent=2, sort_keys=True))
    return int(result["comparison_status"] != "match")


if __name__ == "__main__":
    sys.exit(main())
