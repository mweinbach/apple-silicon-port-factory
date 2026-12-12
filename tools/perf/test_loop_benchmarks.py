"""Fail-closed checks for the interpreter benchmark readers. No compiler or PE needed."""

import argparse
import json
import math
from pathlib import Path
import struct
import tempfile
import unittest
import xml.etree.ElementTree as ET
from unittest.mock import patch

import bench_nojit
import compare_nojit
from bench_nojit import MODES, comparison, digest, live_blocks, read_control, read_times
from bench_pe_loops import TEST, add_binary_options, aggregate, parse, resolve_binary
from bench_static_aot import audit, changed_entry, check_static
from bench_translator import parse as parse_translator
from build_static_runner import check_layout, check_replay, emission, parse_base, read_replay, stage_replay
from loop_fixtures import SUITES, body, cases, copy_control, float_bytes, payload_bytes, windows, zlib_control, zlib_files
from profile_nojit_branches import process_counts, sample_sites, validate_capture
import sqlite_fixture
import zstd_fixture
from summarize_nojit import combine
from verify_pe_loops import parse_links, parse_loops, parse_prefixes


class BranchCounters(unittest.TestCase):
    """A trace contains unrelated processes and two views of the same counts."""

    def test_timed_and_profiled_interpreter_use_the_same_clean_guest_settings(self):
        with patch.dict("os.environ", {"AW2_JIT": "1", "PORT_AOT": "1", "PORT_NOISE": "yes",
                                       "PATH": "/bin"}, clear=True):
            self.assertEqual(bench_nojit.clean_environment(), {"PATH": "/bin"})
        folder = Path("sample")
        timed = bench_nojit.mode_environment(folder, "loops", folder / "cache")
        audit = bench_nojit.mode_environment(folder, "loops", folder / "cache", audit=True)
        self.assertEqual(timed["AW2_JIT"], "0")
        self.assertEqual(timed["PORT_AOT"], "0")
        self.assertEqual(timed["PORT_INTERP_ARM64"], "0")
        self.assertEqual(timed["PORT_INTERP_LOOPS"], "1")
        self.assertEqual(timed["PORT_INTERP_LOOP_STATS"], "0")
        self.assertEqual(audit, dict(timed, PORT_INTERP_LOOP_STATS="1"))
        self.assertEqual(timed["PORT_INTERP_HW_TSO"], "0")
        hardware = bench_nojit.mode_environment(folder, "hw-tso", folder / "cache")
        self.assertEqual(hardware, dict(timed, PORT_INTERP_HW_TSO="1"))
        for key in ("PORT_JIT_TSO", "PORT_JIT_TSO_VEC", "PORT_JIT_TSO_MEMCPY"):
            self.assertEqual(hardware[key], "1")

    def test_trace_has_the_requested_guest_environment_and_el0_mode(self):
        settings = {"PORT_INTERP_LOOPS": "1", "AW2_JIT": "0"}
        mode = "discarded_sampling"
        toc = ET.fromstring('<run><target><environment/></target><data/></run>')
        for key, value in settings.items():
            ET.SubElement(toc[0][0], "item", key=key, value=value)
        table = ET.SubElement(toc[1], "table", target="SINGLE")
        table.set("counting-mode", 'bottleneck "discarded_sampling" EL0')
        validate_capture(toc, mode, settings)
        with self.assertRaises(RuntimeError):
            validate_capture(toc, "discarded_indirect_sampling", settings)
        with self.assertRaises(RuntimeError):
            validate_capture(toc, mode, dict(settings, AW2_JIT="1"))
        with self.assertRaises(RuntimeError):
            table.set("counting-mode", 'bottleneck "discarded_sampling" EL1')
            validate_capture(toc, mode, settings)

    def test_nested_pid_references_are_resolved(self):
        toc, doc = self.sample()
        pid = doc[1][2][0]
        pid.set("id", "42")
        process = doc[2][2]
        process.attrib.clear()
        ET.SubElement(process, "pid", ref="42")
        self.assertEqual(process_counts(toc, doc, "discarded_indirect_sampling")["discarded_call"], 6)

    @staticmethod
    def sample():
        toc = ET.fromstring('<toc><process type="launched" pid="7" return-exit-status="0"/></toc>')
        doc = ET.fromstring('<node><schema name="MetricAggregationForProcess"/></node>')
        for field in ("timestamp", "duration", "process", "metric-value-int", "metric-value-double",
                      "metric-name", "is-precise"):
            ET.SubElement(ET.SubElement(doc[0], "col"), "mnemonic").text = field
        events = {"cycle": 800, "discarded_call": 2, "discarded_indirect_branch": 9, "discarded_return": 3}
        for pid in ("7", "17"):
            for tick, duration, precise, scale in ((0, 1000000, 1, 1), (1000000, 1000000, 1, 2),
                                                    (0, 10000000, 0, 3)):
                for name, value in events.items():
                    row = ET.SubElement(doc, "row")
                    ET.SubElement(row, "start-time").text = str(tick)
                    ET.SubElement(row, "duration").text = str(duration)
                    if name == "cycle" and tick == 0 and precise:
                        ET.SubElement(ET.SubElement(row, "process", id=pid), "pid").text = pid
                    else:
                        ET.SubElement(row, "process", ref=pid)
                    ET.SubElement(row, "uint64").text = str(value * scale)
                    ET.SubElement(row, "fixed-decimal").text = "0.0"
                    ET.SubElement(row, "string").text = name
                    ET.SubElement(row, "boolean").text = str(precise)
        return toc, doc

    def test_process_counts_exclude_other_pids_and_repeated_aggregations(self):
        toc, doc = self.sample()
        self.assertEqual(process_counts(toc, doc, "discarded_indirect_sampling"),
                         dict(cycle=2400, discarded_call=6, discarded_indirect_branch=27, discarded_return=9))
        with self.assertRaises(RuntimeError):
            process_counts(toc, doc, "discarded_sampling")

    @staticmethod
    def pc_sample():
        toc = ET.fromstring('<toc><process type="launched" pid="7" return-exit-status="0"/></toc>')
        doc = ET.fromstring('<node><schema name="SamplingModeSamples"/></node>')
        for field in ("pc", "process", "pmi-event", "backtrace"):
            ET.SubElement(ET.SubElement(doc[0], "col"), "mnemonic").text = field
        event = "discarded_indirect_branch"
        for index, (pid, image) in enumerate(((7, "runner"), (17, "runner"), (7, "library"))):
            row = ET.SubElement(doc, "row")
            ET.SubElement(row, "uint64").text = "4100"
            ET.SubElement(ET.SubElement(row, "process"), "pid").text = str(pid)
            ET.SubElement(row, "string").text = event
            trace = ET.SubElement(row, "backtrace")
            frame = ET.SubElement(trace, "frame", addr="0x1004", id=str(index))
            ET.SubElement(frame, "binary", UUID=image, arch="arm64", **{"load-addr": "0x1000"})
            if index:
                ET.SubElement(trace, "frame", ref="0")  # caller is in the runner
        return toc, doc

    def test_sample_sites_use_only_the_launched_process_and_matching_top_frame(self):
        toc, doc = self.pc_sample()
        row = ET.SubElement(doc, "row")
        ET.SubElement(row, "uint64").text = "4100"
        ET.SubElement(ET.SubElement(row, "process"), "pid").text = "7"
        ET.SubElement(row, "string").text = "discarded_indirect_branch"
        ET.SubElement(ET.SubElement(row, "backtrace"), "frame", ref="0")
        got = sample_sites(toc, doc, "discarded_indirect_sampling", "runner")
        self.assertEqual(got["process_samples"], {"discarded_indirect_branch": 3})
        self.assertEqual(got["runner_offsets"], {"discarded_indirect_branch": {"0x4": 2}})

    def test_sample_sites_reject_unverified_or_mismatched_pcs(self):
        for problem in ("uuid", "event", "frame", "arch", "unaligned", "negative", "empty", "column"):
            with self.subTest(problem=problem), self.assertRaises(RuntimeError):
                toc, doc = self.pc_sample()
                frame = doc[1][3][0]
                if problem == "uuid":
                    frame[0].set("UUID", "other")
                elif problem == "event":
                    doc[1][2].text = "discarded_memory"
                elif problem == "frame":
                    frame.set("addr", "0x1008")
                elif problem == "arch":
                    frame[0].set("arch", "x86_64")
                elif problem == "unaligned":
                    doc[1][0].text = "4101"
                    frame.set("addr", "0x1005")
                elif problem == "negative":
                    frame[0].set("load-addr", "0x2000")
                elif problem == "empty":
                    doc.remove(doc[1])
                else:
                    doc[0][0][0].text = "address"
                sample_sites(toc, doc, "discarded_indirect_sampling", "runner")

    def test_ambiguous_or_unresolved_instruments_cells_are_rejected(self):
        for problem in ("duplicate id", "unknown id", "wrong type", "missing pid", "missing column"):
            with self.subTest(problem=problem), self.assertRaises(RuntimeError):
                toc, doc = self.sample()
                if problem == "duplicate id":
                    doc[1][2][0].set("id", "7")
                elif problem == "unknown id":
                    doc[2][2].set("ref", "42")
                elif problem == "wrong type":
                    doc[1][2][0].set("ref", "7")
                elif problem == "missing pid":
                    doc[1][2].remove(doc[1][2][0])
                else:
                    doc[0][0][0].text = "wrong"
                process_counts(toc, doc, "discarded_indirect_sampling")

    def test_inconsistent_incomplete_or_failed_branch_traces_are_rejected(self):
        for problem in ("missing", "duplicate", "disagree", "empty", "failed", "other", "fraction", "duration"):
            with self.subTest(problem=problem), self.assertRaises(RuntimeError):
                toc, doc = self.sample()
                if problem == "missing":
                    doc.remove(doc[2])
                elif problem == "duplicate":
                    doc.append(doc[2])
                elif problem == "disagree":
                    doc[2][3].text = "0"
                elif problem == "empty":
                    toc[0].set("pid", "42")
                elif problem == "failed":
                    toc[0].set("return-exit-status", "1")
                elif problem == "other":
                    doc[2][5].text = "not-a-branch"
                elif problem == "duration":
                    doc[2][1].text = "10000000"
                else:
                    doc[2][4].text = "0.75"
                process_counts(toc, doc, "discarded_indirect_sampling")


class TimingPackets(unittest.TestCase):
    def test_image_layout_distinguishes_relocation_from_missing_or_ambiguous_data(self):
        moved = "module loops.exe (base=0x150000000, preferred=0x140000000): running"
        self.assertEqual(bench_nojit.image_layout(moved), {"base": "0x150000000", "preferred": "0x140000000"})
        self.assertIsNone(bench_nojit.image_layout("no loader record"))
        for bad in (moved + "\n" + moved, moved.replace("preferred=", "other="),
                    moved.replace("0x150000000", "0x0"), moved.replace("0x140000000", "0x10000000000000000")):
            with self.assertRaisesRegex(RuntimeError, "guest image address"):
                bench_nojit.image_layout(bad)

    def test_float_inputs_use_two_distinct_single_streams_and_one_double(self):
        for n in (256, 1024, 65536):
            data = float_bytes(n)
            self.assertEqual(len(data), 16 * n)
            values = struct.unpack(f"<{2 * n}f{n}d", data)
            self.assertNotEqual(values[:n], values[n:2 * n])
            for stream in (values[:n], values[n:2 * n], values[2 * n:]):
                self.assertTrue(all(map(math.isfinite, stream)))
                self.assertLess(min(stream), 0)
                self.assertGreater(max(stream), 0)

    def test_call_sizes_change_work_and_data_together(self):
        for n in (256, 1024, 4096):
            asm = body(16384, False, "assembly", n)
            self.assertIn(f"mov r11d, {16384 // n}\n", asm)
            self.assertIn(f"mov r10d, {n}\n", asm)
            self.assertIn("mov r10d, 16\n", asm)
            self.assertIn(f".zero {n * 8}\n", asm)
            self.assertEqual(body(16384, False, "mixed", n).count(".byte "), n // 4)
        for iterations, n in ((16384, 128), (16384, 0), (1025, 1024), (0, 1024)):
            with self.assertRaises(ValueError):
                body(iterations, False, "compiled", n)

    def test_zlib_reference_and_source_selection(self):
        with self.assertRaises(ValueError):
            zlib_files(None)
        # Also checked by separately compiled x86-64 zlib on both hosts.
        self.assertEqual(zlib_control(4096, 131072), {
            "lib_adler": 4630949570319622066,
            "lib_crc": 5902370463164645505,
            "lib_inflate": 2554184569541268997,
        })
        self.assertNotEqual(zlib_control(4096, 131072), zlib_control(4096, 65536))

    def test_copy_digests_match_independently_built_x86_controls(self):
        for suite in ("copy-sse", "copy-avx2"):
            results = copy_control(suite, 4096, 1048576)
            self.assertEqual(set(results), set(cases(suite)))
            self.assertEqual(results["samples"], 12600600358930870016)
            self.assertEqual(results["blocks"], 2852168232891899282)
            self.assertEqual(results["ordered"], results["pixels"])
            self.assertNotEqual(results, copy_control(suite, 4096, 524288))
        results = copy_control("transfers", 1024, 524288)
        self.assertEqual(set(results), set(cases("transfers")))
        self.assertEqual(results["copy16_aligned"], 3063421560700927531)
        self.assertEqual(results["copy32_src"], 3957695744986965191)
        self.assertEqual(results["fill32_skew"], 4132633016530505685)
        for width in (16, 32, 64):
            self.assertEqual(results[f"copy{width}_skew"], results[f"copy{width}_src"])
            self.assertEqual(results[f"copy{width}_aligned"], results[f"copy{width}_dst"])

    def test_zstd_external_inputs_and_reference(self):
        with self.assertRaises(ValueError):
            zstd_fixture.files(None)
        data = payload_bytes(4096)[:4096]
        inputs = zstd_fixture.inputs(data)
        self.assertEqual(list(inputs), cases("zstd"))
        self.assertEqual(inputs["zstd_periodic"], data)
        self.assertEqual(set(inputs["zstd_symbols"]), set(range(32)))
        self.assertEqual(zstd_fixture.control(data, 131072), {
            "zstd_periodic": 16271239284842786811,
            "zstd_symbols": 13678022339631688441,
        })
        self.assertNotEqual(zstd_fixture.control(data, 131072), zstd_fixture.control(data, 65536))

    def test_sqlite_reference_and_returning_entry(self):
        with self.assertRaises(ValueError):
            sqlite_fixture.files(None)
        # Cross-checked against the x86 builds of SQLite on Darwin and Windows.
        self.assertEqual(sqlite_fixture.control(4096, 16384), {
            "sql_scan": 6057286437530308893,
            "sql_join": 15370914043633342073,
            "sql_group": 519042002158008630,
        })
        self.assertNotEqual(sqlite_fixture.control(4096, 16384), sqlite_fixture.control(4096, 8192))
        for suite in ("sqlite", "sqlite-order", "compiled"):
            code = windows(16384, 2, suite, 4096)
            sqlite = suite != "compiled"
            self.assertEqual(".globl main\n" in code, sqlite)
            self.assertEqual(".globl mainCRTStartup\n" in code, not sqlite)
            self.assertEqual(code.count("call bench_sqlite_close"), int(sqlite))

    def test_sqlite_orders_change_direction_without_changing_frequency(self):
        with self.assertRaises(ValueError):
            sqlite_fixture.order_values(4095)
        for count in (0, 4095, 8193):
            with self.assertRaises(ValueError):
                sqlite_fixture.order_control(4096, count)
        for size in (256, 4096, 65536):
            orders = sqlite_fixture.order_values(size)
            self.assertEqual(list(orders), cases("sqlite-order"))
            flips = {}
            for name, values in orders.items():
                self.assertEqual(sorted(values), list(range(size)))
                outcomes = [v < size // 2 for v in values]
                self.assertEqual(sum(outcomes), size // 2)
                flips[name] = sum(a != b for a, b in zip(outcomes, outcomes[1:]))
            self.assertEqual(flips["sql_ordered"], 1)
            self.assertEqual(flips["sql_alternating"], size - 1)
            self.assertGreater(flips["sql_permuted"], size // 3)
            self.assertLess(flips["sql_permuted"], 2 * size // 3)
            self.assertEqual(len(set(sqlite_fixture.order_control(size, size).values())), 3)
        self.assertEqual(sqlite_fixture.order_control(4096, 16384), {
            "sql_ordered": 6305175150964272201,
            "sql_alternating": 3330366044612531273,
            "sql_permuted": 13208669086081920073,
        })
        self.assertNotEqual(sqlite_fixture.order_control(4096, 8192),
                            sqlite_fixture.order_control(4096, 16384))

    @patch("sys.stderr")
    def test_sqlite_order_requires_source_and_checks_each_x86_result(self, _err):
        with patch("sys.argv", ["bench_nojit", "--suite", "sqlite-order"]), self.assertRaises(SystemExit):
            bench_nojit.main()
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for file in ("sqlite3.c", "sqlite3.h"):
                (root / file).touch()
            args = argparse.Namespace(suite="sqlite-order", sqlite_source=root, oracle=True, elements=4096,
                                      iterations=16384, samples=5, zstd_lib=None, zlib_source=None, library_opt="O2")
            expected = sqlite_fixture.order_control(args.elements, args.iterations)
            with patch.object(bench_nojit, "build", return_value=root / "loops.exe"):
                def run(results):
                    (root / "control.txt").write_text("".join(f"{k} {v}\n" for k, v in results.items()))
                    return bench_nojit.build_workload(root, args)[2]

                self.assertEqual(run(expected), expected)
                with self.assertRaisesRegex(RuntimeError, "independent x86 build disagree"):
                    run(dict(expected, sql_permuted=expected["sql_ordered"]))

    def test_guest_and_oracle_coverage(self):
        for suite in SUITES:
            names = cases(suite)
            self.assertGreater(len(names), 1)
            self.assertEqual(len(set(names)), len(names))
            rows = [f"{n} {i}" for i, n in enumerate(names)]
            expected = read_control("\n".join(rows), names)
            for invalid in (rows[:-1], rows + rows[:1], rows + ["junk 1"],
                            rows[:-1] + [names[-1] + " -1"], rows[:-1] + [names[-1] + f" {2**64}"]):
                with self.assertRaises(RuntimeError):
                    read_control("\n".join(invalid), names)
            fields = [1_000_000_000]
            now = 0
            for duration in (2000, 16, 24):
                for i in range(len(names)):
                    fields.extend([now, now + duration, i])
                    now += duration

            def packet(numbers):
                return "TIMING01" + "".join(f"{v:016X}" for v in numbers) + "\n"

            text = packet(fields)
            self.assertEqual(read_times(text, 8, 2, expected, suite), {n: [2, 3] for n in names})
            for bad in (text + text, text[:-3], text[:-1] + "error", "x" + text,
                        packet(fields[:-1] + [0]), packet([0] + fields[1:]),
                        packet(fields[:2] + [0] + fields[3:])):
                with self.assertRaises(RuntimeError):
                    read_times(bad, 8, 2, expected, suite)

    def test_exact_aot_registration(self):
        line = "123/123 blocks live in cache, 0 verify mismatches (123 verified)"
        self.assertEqual(live_blocks(line), 123)
        for bad in ("", line + "\n" + line, line.replace("123/", "11/"),
                    line.replace("123 verified", "0 verified"), line.replace("0 verify", "1 verify")):
            with self.assertRaises(RuntimeError):
                live_blocks(bad)

    def test_paired_ratios_use_per_process_medians(self):
        medians = {"a": {"fast": 8, "loops": 2, "jit": 1}, "b": {"fast": 4, "loops": 1, "jit": 2}}
        run = {m: {k: [v[m], v[m], 1000] for k, v in medians.items()} for m in ("fast", "jit", "loops")}
        run["aot"] = run["jit"]
        coverage = {"loops": {"steps": 100, "loop_ops": {"a": 42, "b": 39}}}
        data = comparison(medians, [run], coverage)
        self.assertEqual(data["within_2x_jit"], 2)
        self.assertEqual(data["faster_than_fast"], 2)
        self.assertAlmostEqual(data["loop_step_fraction"], 0.81)
        self.assertAlmostEqual(data["median_paired_geomeans"]["fast_over_loops"], 4)
        self.assertAlmostEqual(data["median_paired_geomeans"]["loops_over_jit"], 1)


class CombinedReports(unittest.TestCase):
    @staticmethod
    def record(suite, speed):
        values = dict(fast=speed, prefix=3, loops=1, jit=1, aot=2)
        medians = {case: values.copy() for case in cases(suite)}
        coverage = {m: {"steps": 42} for m in MODES}
        coverage["loops"]["loop_ops"] = {"a": 21}
        coverage["jit"]["compiles"] = 2
        coverage["aot"].update(compiles=0, verified_blocks=2)
        return (dict(suite=suite, elements=1024, iterations=8192, runs=1, samples=1, oracle=True,
                     sha256={"guest": suite, "runner": "test"}, coverage=coverage,
                     results=dict.fromkeys(medians, 123), median_ns_per_iteration=medians),
                [{m: {case: [v] for case in medians} for m, v in values.items()}])

    def test_equal_case_weighting_instead_of_averaging_suite_averages(self):
        a, b = self.record("compiled", 4), self.record("float", 1)
        stats = combine([a, b])["comparison"]
        n, m = len(cases("compiled")), len(cases("float"))
        self.assertEqual(stats["cases"], n + m)
        self.assertEqual(stats["faster_than_fast"], n)
        self.assertAlmostEqual(stats["median_paired_geomeans"]["fast_over_loops"], 4 ** (n / (n + m)))
        self.assertEqual(stats["loop_step_fraction"], 0.5)

    def test_do_not_mix_library_optimization_levels(self):
        a, b = self.record("zstd", 2), self.record("sqlite", 2)
        a[0]["library_opt"] = "O3"
        b[0]["library_opt"] = "Os"
        with self.assertRaisesRegex(RuntimeError, "settings differ"):
            combine([a, b])
        b[0]["library_opt"] = "O3"
        self.assertEqual(combine([a, b])["config"]["library_opt"], "O3")

    def test_reject_unequal_configs_incomplete_rounds_and_inconsistent_audits(self):
        a = self.record("compiled", 4)
        for change in range(9):
            b, runs = self.record("float", 2)
            first = cases("float")[0]
            if change == 0:
                b["sha256"]["runner"] = "other"
            elif change == 1:
                b["elements"] *= 2
            elif change == 2:
                del runs[0]["fast"]
            elif change == 3:
                runs[0]["jit"][first] = [math.nan]
            elif change == 4:
                b["coverage"]["jit"]["steps"] -= 1
            elif change == 5:
                b["coverage"]["aot"]["compiles"] = 3
            elif change == 6:
                b["median_ns_per_iteration"][first]["loops"] *= 2
            elif change == 7:
                b["coverage"]["loops"]["loop_ops"] = {"a": 43}
            else:
                runs.clear()
            with self.subTest(change=change), self.assertRaises(RuntimeError):
                combine([a, (b, runs)])
        with self.assertRaises(RuntimeError):
            combine([a, a])


class SavedWorkloads(unittest.TestCase):
    def test_rotating_audits_track_guest_placement_for_each_mode(self):
        control = {"work": 101}
        args = argparse.Namespace(iterations=1, samples=1, suite="compiled")
        logs = [f"module loops.exe (base={hex((i + 1) << 32)}, preferred=0x140000000)"
                for i in range(len(MODES))]
        with patch("bench_nojit.launch", side_effect=logs), patch("bench_nojit.read_times"), \
                patch("bench_nojit.interpreter_coverage", return_value={"steps": 41}), \
                patch("bench_nojit.compiled_coverage", return_value={"steps": 41}):
            coverage, layouts = bench_nojit.audit_modes(Path(), None, None, args, control)
        self.assertEqual(coverage, dict.fromkeys(MODES, {"steps": 41}))
        self.assertEqual(layouts, dict(zip(MODES, map(bench_nojit.image_layout, logs))))

    @staticmethod
    def fixture(root):
        report, _ = CombinedReports.record("zstd", 2)
        guest = root / "guest" / "loops.exe"
        guest.parent.mkdir()
        guest.write_bytes(b"saved code")
        report["sha256"].update(guest=digest(guest), zstd_sources={"file.c": "source"})
        (guest.parent / "control.txt").write_text("".join(f"{name} 123\n" for name in cases("zstd")))
        (root / "results.json").write_text(json.dumps(report))
        return report, guest

    @patch("sys.stderr")
    def test_library_optimization_cannot_relabel_a_saved_guest_or_a_kernel(self, _err):
        for argv in (["--suite", "compiled"], ["--replay", "unused"]):
            with patch("sys.argv", ["bench_nojit", *argv, "--library-opt", "O3"]), self.assertRaises(SystemExit):
                bench_nojit.main()
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            report, _ = self.fixture(root)
            for opt in ("O3", "Os", "O2", "unknown"):
                report["library_opt"] = opt
                (root / "results.json").write_text(json.dumps(report))
                if opt == "unknown":
                    with self.assertRaisesRegex(RuntimeError, "library optimization"):
                        bench_nojit.saved_workload(root)
                else:
                    saved, _ = bench_nojit.saved_workload(root)
                    self.assertEqual(saved["library_opt"], opt)

    def test_reject_multiple_or_partial_compiled_receipts(self):
        log = "guest instrs 42: aot 0 (0%), runtime_jit 42 (100%)\nruntime_jit_compiles: 1 (reasons: [])\n"
        self.assertEqual(bench_nojit.compiled_coverage(log, "jit"), {"steps": 42, "compiles": 1})
        for extra in [log, "guest instrs ?", "runtime_jit_compiles: 2 "]:
            with self.assertRaises(RuntimeError):
                bench_nojit.compiled_coverage(log + extra, "jit")

    def test_replay_copies_only_verified_inputs_and_keeps_the_old_run_intact(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            original, guest = self.fixture(root)
            (guest.parent / "unrelated").touch()
            out = root / "new"
            out.mkdir()
            report, source = bench_nojit.saved_workload(root)
            copied, sources, control = bench_nojit.replay_workload(out, report, source)
            self.assertEqual(sources, original["sha256"]["zstd_sources"])
            self.assertEqual(control, original["results"])
            self.assertEqual(digest(copied), digest(guest))
            self.assertEqual(sorted(p.name for p in copied.parent.iterdir()), ["control.txt", "loops.exe"])
            self.assertEqual(json.loads((root / "results.json").read_text()), original)
            guest.write_bytes(b"changed")
            with self.assertRaises(RuntimeError):
                bench_nojit.saved_workload(root)
            (root / "after").mkdir()
            with self.assertRaises(RuntimeError):
                bench_nojit.replay_workload(root / "after", report, source)

    @patch("builtins.print")
    def test_replay_checks_the_new_audit_before_starting_rotations(self, _print):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            report, guest = self.fixture(root)
            coverage = report["coverage"]
            for mode in coverage.values():
                mode["steps"] += 1
            argv = ["bench_nojit", "--replay", str(root), "--out-root", str(root), "--runner", str(guest)]
            with patch("sys.argv", argv), patch("bench_nojit.build") as build, \
                    patch("bench_nojit.launch", return_value="built 2 blocks") as launch, \
                    patch("bench_nojit.audit_modes", return_value=(coverage, {})):
                with self.assertRaisesRegex(RuntimeError, "instruction count"):
                    bench_nojit.main()
                build.assert_not_called()
                launch.assert_called_once()
                self.assertTrue(launch.call_args.kwargs["prewarm"])

    def test_replay_rejects_changed_controls_settings_and_mismatched_audits(self):
        for change in ["samples", "iterations", "results", "coverage", "oracle"]:
            with self.subTest(change=change), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                report, _ = self.fixture(root)
                if change == "results":
                    report["results"][cases("zstd")[0]] += 1
                elif change == "coverage":
                    report["coverage"]["jit"]["steps"] -= 1
                else:
                    report[change] = 0
                (root / "results.json").write_text(json.dumps(report))
                with self.assertRaises(RuntimeError):
                    bench_nojit.saved_workload(root)


class RunnerComparisons(unittest.TestCase):
    def test_scalar_transitions_are_a_subset_of_link_ops(self):
        old = ("loop-profile region_guest_ops=42\nloop-kernel scalar_prefix guest_ops=26\n"
               "loop-kernel scalar_link guest_ops=10\n")
        extra = "loop-scalar table_entries=3 table_links=9\n"
        first = bench_nojit.interpreter_coverage(old, "loops", "sqlite")
        self.assertNotIn("scalar", first)
        current = bench_nojit.interpreter_coverage(old + extra, "loops", "sqlite")
        self.assertEqual(current.pop("scalar"), {"table_entries": 3, "table_links": 9})
        self.assertEqual(current, first)
        for bad in [extra * 2, extra.replace("=3", "=0"), extra.replace("=9", "=11"), "loop-scalar table_entries=3\n"]:
            with self.assertRaisesRegex(RuntimeError, "scalar table counters"):
                bench_nojit.interpreter_coverage(old + bad, "loops", "sqlite")
        with self.assertRaisesRegex(RuntimeError, "scalar table counters"):
            bench_nojit.interpreter_coverage("loop-profile region_guest_ops=42\n" + extra, "fast", "sqlite")

    @patch("builtins.print")
    def test_jit_comparison_requires_exclusive_jit_execution_for_both_runners(self, _print):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            report, guest = SavedWorkloads.fixture(root)
            report["library_opt"] = "Os"
            (root / "results.json").write_text(json.dumps(report))
            fields = [1_000_000_000]
            for i in range(2 * len(cases("zstd"))):
                fields.extend([2 * i, 2 * i + 1, 123])
            packet = "TIMING01" + "".join(f"{v:016X}" for v in fields) + "\n"
            receipt = "guest instrs 42: aot 0 (0%), runtime_jit 42 (100%)\nruntime_jit_compiles: 1 (reasons: [])\n"
            with patch("compare_nojit.launch", return_value=packet + receipt) as launch:
                data = compare_nojit.compare(root, guest, guest, 2, root, mode="jit")
                self.assertEqual((data["mode"], data["library_opt"]), ("jit", "Os"))
                self.assertEqual(data["coverage"]["candidate"], {"steps": 42, "compiles": 1})
                self.assertEqual([call.args[3] for call in launch.call_args_list], ["jit"] * 6)
            for bad in [receipt.replace("jit 42", "jit 41"), receipt.replace("compiles: 1", "compiles: 0"),
                        receipt.replace("42", "40"), "loop-profile region_guest_ops=42\n"]:
                with patch("compare_nojit.launch", side_effect=[packet + receipt, packet + bad]), \
                        self.assertRaises(RuntimeError):
                    compare_nojit.compare(root, guest, guest, 2, root, mode="jit")

    @patch("builtins.print")
    def test_gap_balances_all_orders_and_compares_each_build_to_its_own_jit(self, _print):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            _, guest = SavedWorkloads.fixture(root)
            candidate = root / "new"
            candidate.write_bytes(b"new runner")
            clocks = {(guest, "loops"): 12, (candidate, "loops"): 8,
                      (guest, "jit"): 2, (candidate, "jit"): 1}
            receipts = {"loops": "loop-profile region_guest_ops=42\nloop-kernel scalar_prefix guest_ops=17\n",
                        "jit": "guest instrs 42: aot 0 (0%), runtime_jit 42 (100%)\nruntime_jit_compiles: 1 (ok)\n"}

            def run(runner, binary, folder, tier, cache, *, audit):
                self.assertEqual(binary, guest)
                fields = [1_000_000_000]
                for i in range(2 * len(cases("zstd"))):
                    fields.extend([32 * i, 32 * i + clocks[runner, tier], 123])
                packet = "TIMING01" + "".join(f"{v:016X}" for v in fields) + "\n"
                base = "0x150000000" if runner == candidate and not audit else "0x140000000"
                image = f"module loops.exe (base={base}, preferred=0x140000000)\n"
                return image + packet + (receipts[tier] if audit else "")

            with patch("compare_nojit.launch", side_effect=run) as launch:
                data = compare_nojit.compare(root, guest, candidate, 8, root, mode="gap")
            self.assertEqual(data["mode"], "gap")
            self.assertEqual(len(data["coverage"]), 4)
            layouts = data["image_layouts"]
            self.assertEqual(set(layouts["audit"]), set(data["coverage"]))
            self.assertTrue(all(row["base"] == row["preferred"] for row in layouts["audit"].values()))
            self.assertEqual(len(layouts["runs"]), 8)
            for row in layouts["runs"]:
                self.assertEqual(set(row), set(layouts["audit"]))
                for key, image in row.items():
                    self.assertEqual(image["base"] != image["preferred"], key.startswith("candidate_"))
            self.assertEqual([c.kwargs["audit"] for c in launch.call_args_list], [True] * 4 + [False] * 32)
            timed = [(c.args[0], c.args[3]) for c in launch.call_args_list[4:]]
            for start in (0, 16):
                rows = [timed[j:j + 4] for j in range(start, start + 16, 4)]
                self.assertTrue(all(set(row) == set(clocks) for row in rows))
                self.assertTrue(all(set(column) == set(clocks) for column in zip(*rows)))
                self.assertEqual(len({pair for row in rows for pair in zip(row, row[1:])}), 12)
            for name, expected in (("loops", 2 / 3), ("jit", 1 / 2),
                                   ("baseline_over_jit", 6), ("candidate_over_jit", 8)):
                stats = data["comparisons"][name]
                self.assertAlmostEqual(stats["overall"]["ratio"], expected)
                for case in stats["cases"].values():
                    self.assertAlmostEqual(case["ratio"], expected)
            with self.assertRaisesRegex(RuntimeError, "sets of four"):
                compare_nojit.compare(root, guest, candidate, 6, root, mode="gap")
            for tier in receipts:
                with patch.dict(receipts, {tier: receipts[tier].replace("42", "39")}), \
                        patch("compare_nojit.launch", side_effect=run), \
                        self.assertRaisesRegex(RuntimeError, "instruction count"):
                    compare_nojit.compare(root, guest, candidate, 4, root, mode="gap")

    def test_ratios_pair_the_same_round_before_combining_queries(self):
        runs = [{"baseline": {"a": [a, a, 999], "b": [2]},
                 "candidate": {"a": [c, c, 999], "b": [8]}}
                for a, c in [(2, 1), (100, 25), (4, 3)]]
        result = compare_nojit.paired(runs, ("a", "b"))
        self.assertEqual(result["cases"]["a"], {"ratio": 0.5})
        self.assertAlmostEqual(result["overall"]["ratio"], math.sqrt(2))
        self.assertNotIn("median_interval_95", compare_nojit.summarize(range(5)))
        self.assertEqual(compare_nojit.summarize(range(20))["median_interval_95"], [5, 14])

    def test_hardware_tso_needs_successful_switches_and_restoration(self):
        marker = "emu: hardware TSO transfer completed and ARM ordering restored\n"
        counters = ("emu: loop-hw-tso entered=3 restored=3 denied_threads=0 "
                    "scalar_elements=1024 vector_elements=2046 mapped_vectors=0\n")
        proof = compare_nojit.hardware_coverage
        self.assertEqual(proof(marker + counters, True, True)["restored"], 3)
        transforms = counters.replace("1024", "0").replace("2046", "0").replace("mapped_vectors=0", "mapped_vectors=1536")
        self.assertEqual(proof(marker + transforms, True, True)["mapped_vectors"], 1536)
        self.assertIsNone(proof(marker, True, False))
        self.assertIsNone(proof("", False, True))
        for invalid in ["", counters, marker, marker * 2 + counters, marker + counters * 2,
                        marker + counters.replace("restored=3", "restored=2"),
                        marker + counters.replace("denied_threads=0", "denied_threads=1"),
                        marker + counters.replace("2046", "511"),
                        marker + counters.replace("1024", "0").replace("2046", "0"),
                        marker + "emu: hardware TSO denied\n" + counters]:
            with self.assertRaises(RuntimeError):
                proof(invalid, True, True)
        for log, enabled in [("", True), ("emu: hardware TSO denied\n", True),
                             (marker, False), (marker + counters, True)]:
            with self.assertRaises(RuntimeError):
                proof(log, enabled, False)

    @patch("builtins.print")
    def test_hardware_tso_pairs_one_executable_and_rejects_inconsistent_audits(self, _print):
        report, _ = CombinedReports.record("copy-sse", 2)
        for coverage in report["coverage"].values():
            coverage["steps"] = 4096
        audit = "loop-profile region_guest_ops=4096\nloop-kernel vector_transfer guest_ops=2048\n"
        marker = "hardware TSO transfer completed and ARM ordering restored\n"
        counters = ("loop-hw-tso entered=1 restored=1 denied_threads=0 "
                    "scalar_elements=0 vector_elements=1024 mapped_vectors=0\n")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            runner, guest = root / "runner", root / "guest"
            runner.write_bytes(b"runner")
            guest.write_bytes(b"guest")
            report["sha256"]["guest"] = digest(guest)
            times = dict.fromkeys(cases("copy-sse"), [1])
            with patch("compare_nojit.saved_workload", return_value=(report, guest)), \
                    patch("compare_nojit.read_times", return_value=times):
                def compare():
                    return compare_nojit.compare(root, runner, runner, 2, root, mode="hw-tso")

                with patch("compare_nojit.launch", side_effect=[
                        audit, audit + marker + counters, "", marker, marker, ""]) as launch:
                    result = compare()
                    self.assertEqual([c.args[3] for c in launch.call_args_list],
                                     ["loops", "hw-tso", "loops", "hw-tso", "hw-tso", "loops"])
                    self.assertEqual(result["coverage"]["candidate"]["hw_tso"]["vector_elements"], 1024)
                with self.assertRaisesRegex(RuntimeError, "same signed runner"):
                    compare_nojit.compare(root, guest, runner, 2, root, mode="hw-tso")
                with patch.dict(report, oracle=False), self.assertRaisesRegex(RuntimeError, "oracle"):
                    compare()
                for invalid in (audit.replace("2048", "2047") + marker + counters,
                                audit + marker + counters.replace("1024", "2049"),
                                audit + marker + counters.replace("mapped_vectors=0", "mapped_vectors=1"),
                                audit + marker + counters.replace("scalar_elements=0", "scalar_elements=1")):
                    with patch("compare_nojit.launch", side_effect=[audit, invalid]), self.assertRaises(RuntimeError):
                        compare()

    @patch("builtins.print")
    def test_replay_alternates_runners_and_checks_the_saved_guest_and_both_audits(self, _print):
        report, _ = CombinedReports.record("zstd", 2)
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "guest").mkdir()
            baseline, candidate, guest = root / "old", root / "new", root / "guest/loops.exe"
            for file in (baseline, candidate, guest):
                file.write_bytes(file.name.encode())
            report["sha256"]["guest"] = digest(guest)
            (root / "results.json").write_text(json.dumps(report))
            names = cases("zstd")
            (guest.parent / "control.txt").write_text("".join(f"{name} 123\n" for name in names))
            fields = [1_000_000_000]
            for n in range(2 * len(names)):
                fields.extend([2 * n, 2 * n + 1, 123])
            packet = "TIMING01" + "".join(f"{v:016X}" for v in fields) + "\n"
            good = "loop-profile region_guest_ops=42\nloop-kernel scalar_prefix guest_ops=17\n"
            with patch("compare_nojit.launch", return_value=packet + good) as launch:
                result = compare_nojit.compare(root, baseline, candidate, 2, root)
                self.assertEqual([call.args[0] for call in launch.call_args_list],
                                 [baseline, candidate, baseline, candidate, candidate, baseline])
                self.assertEqual([call.kwargs["audit"] for call in launch.call_args_list],
                                 [True, True, False, False, False, False])
                self.assertEqual(result["candidate_over_baseline"]["overall"]["ratio"], 1)
                self.assertEqual(result["sha256"]["candidate"], digest(candidate))
                self.assertEqual(result["image_layouts"]["audit"], {"baseline": None, "candidate": None})
            for bad in (good * 2, good.replace("42", "41"), good.replace("17", "43")):
                with patch("compare_nojit.launch", side_effect=[packet + good, packet + bad]):
                    with self.assertRaises(RuntimeError):
                        compare_nojit.compare(root, baseline, candidate, 2, root)
            with patch("compare_nojit.launch", side_effect=[packet + good, packet + good, packet,
                                                            packet[:-17] + "0000000000000000\n"]):
                with self.assertRaisesRegex(RuntimeError, "expected"):
                    compare_nojit.compare(root, baseline, candidate, 2, root)
            guest.write_bytes(b"edited")
            with patch("compare_nojit.launch") as launch, self.assertRaisesRegex(RuntimeError, "guest changed"):
                compare_nojit.compare(root, baseline, candidate, 2, root)
            launch.assert_not_called()


class StaticReports(unittest.TestCase):
    def test_replay_uses_only_typed_entries_and_requires_exact_emitted_set(self):
        with tempfile.TemporaryDirectory() as tmp:
            a, b, cache = (Path(tmp) / name for name in ("a", "b", "cache"))
            fp = "01" * 16
            file = f"probe.exe-{fp}.tsv"
            hdr = (f"# port-factory-callbacks v1\n# module=probe.exe\n# fp={fp}\n"
                   "# size=0x4000\n# timestamp=0x1\n# entry=0x1000\n")
            worker, eh = "0x00001000\tworker\n", "0x00001000\teh_continuation\n"
            for dest, rows in ((a, worker), (b, worker + eh)):
                (dest / "callbacks").mkdir(parents=True)
                (dest / "callbacks" / file).write_text(hdr + rows)
                (dest / "guest.aot").write_bytes(b"ignored")
            merged = stage_replay([a, b], cache)
            self.assertFalse((cache / "guest.aot").exists())
            self.assertEqual(merged, read_replay(cache))
            emitted = cache / "replayed" / "callbacks" / file
            emitted.parent.mkdir(parents=True)
            emitted.write_text(hdr + worker + eh)
            self.assertEqual(check_replay(cache, merged)[file]["roots"], 2)
            for bad in (hdr, hdr + worker, hdr + worker * 2, hdr + worker + eh + "0x00001010\ttimer\n",
                        hdr.replace(fp, "02" * 16) + worker + eh, hdr + worker + "0x1000\ttimer\n",
                        hdr.replace("timestamp=0x1", "timestamp=0x2") + worker + eh):
                emitted.write_text(bad)
                with self.subTest(bad=bad), self.assertRaises(RuntimeError):
                    check_replay(cache, merged)
            emitted.unlink()
            emitted.symlink_to(b / "callbacks" / file)
            with self.assertRaises(RuntimeError):
                check_replay(cache, merged)
            with self.assertRaises(RuntimeError):
                stage_replay([Path(tmp) / "empty"], Path(tmp) / "out")

    def test_explicit_image_layout_requires_a_unique_exact_mapping(self):
        base = parse_base("0x8140000000")
        self.assertEqual(base, 0x8140000000)
        for bad in ("", "8140000000", "0x0", "0x100000fff", "0x800000000000", "0x+8140000000"):
            with self.subTest(bad=bad), self.assertRaises(argparse.ArgumentTypeError):
                parse_base(bad)
        exe = Path("guest/App.exe")
        log = "mapped app.exe at 0x8140000000-0x8140004000\n"
        check_layout(log, exe, base)
        for bad in ("", log * 2, log.replace("app.exe", "appXexe"), log.replace("0x81", "0x82")):
            with self.subTest(bad=bad), self.assertRaises(RuntimeError):
                check_layout(bad, exe, base)

    def test_prelink_summary_requires_complete_objects(self):
        log = ("Total: 2 module(s) prewarmed, 0 skipped, 1 root(s), 10 ARM64 block(s), 1200 bytes\n"
               "Total: 2 object(s), 10 ARM64 block(s) (0 skipped reloc), 4 direct link(s), 2000 bytes")
        self.assertEqual(emission(log), dict(objects=2, blocks=10, direct_links=4, object_bytes=2000))
        for old, new in (("0 skipped", "1 skipped"), ("(0 skipped", "(1 skipped"), ("2 object", "1 object"),
                         ("10 ARM64 block(s) (", "9 ARM64 block(s) ("), (log, log * 2), (log, "")):
            with self.subTest(old=old), self.assertRaises(RuntimeError):
                emission(log.replace(old, new))

    def test_change_only_the_entry_in_a_copy(self):
        data = bytearray(1024)
        data[:2] = b"MZ"
        struct.pack_into("<I", data, 60, 64)
        struct.pack_into("<4sHH", data, 64, b"PE\0\0", 0x8664, 1)
        struct.pack_into("<H", data, 84, 240)
        struct.pack_into("<H", data, 88, 0x20b)
        struct.pack_into("<I", data, 104, 0x1010)
        struct.pack_into("<4I", data, 336, 128, 0x1000, 512, 512)
        struct.pack_into("<I", data, 364, 0x60000020)
        original = bytes(data)
        patched = changed_entry(original)
        self.assertEqual(patched, original[:528] + bytes.fromhex("b825000000c3") + original[534:])
        for offset in (0, 60, 64, 68, 70, 84, 88, 104, 336, 340, 344, 348, 364):
            bad = bytearray(data)
            struct.pack_into("<I", bad, offset, 0)
            with self.subTest(offset=offset), self.assertRaises(RuntimeError):
                changed_entry(bad)
        for bad in (patched, original[:511], original[:60], original[:-1]):
            with self.assertRaises(RuntimeError):
                changed_entry(bad)

    def test_require_signed_dispatch_and_explicit_miss_on_changed_pe(self):
        policy = "PORT_EXEC_MODE=static-aot; MAP_JIT disabled\ntranslator enabled\n"
        binding = "bound static AOT module loops.exe at 0x10..0x20 (18 blocks, enter=0x30)\n"
        log = policy + binding + "initialized zero-MAP_JIT static-AOT dispatch\nentry point returned 0\n"
        negative = policy + "image hash mismatch\nentry point returned 37\n"
        check_static(log, 18)
        check_static(negative, 18, True)
        for bad in (log + binding, log + "blocks live", log.replace(policy, ""), log.replace("18", "17"),
                    log.replace("initialized", "omitted"), log + "image hash mismatch", negative):
            with self.assertRaises(RuntimeError):
                check_static(bad, 18)
        for bad in (negative + binding, negative + "TIMING01", negative.replace("hash", "size"), log):
            with self.assertRaises(RuntimeError):
                check_static(bad, 18, True)

    def test_require_all_steps_in_one_tier(self):
        def summary(aot, jit, interp, compiles):
            return ("aot-strict summary (mode=report)\n"
                    f"guest instrs 42: aot {aot} (0%), runtime_jit {jit} (0%), interp_fast {interp} (0%), "
                    "interp_generic 0 (0%), interp_mmx 0 (0%), soft_fp 0 (0%), traps 0 (0%)\n"
                    f"runtime_jit_compiles: {compiles} (reasons: [])\nloop-profile region_guest_ops={interp}\n")
        positive = summary(42, 0, 0, 0)
        self.assertEqual(audit(positive, "static", 42)["aot"], 42)
        self.assertEqual(audit(summary(0, 42, 0, 4), "jit", 42)["compiles"], 4)
        self.assertEqual(audit(summary(0, 0, 42, 0), "changed", 99)["interp_fast"], 42)
        self.assertEqual(audit(summary(5, 0, 37, 0), "partial", 42)["interp_fast"], 37)
        for bad in (positive, summary(0, 0, 42, 0), summary(0, 1, 41, 1), summary(5, 0, 37, 1)):
            with self.assertRaises(RuntimeError):
                audit(bad, "partial", 42)
        for bad in (positive * 2, summary(42, 0, 0, 1), summary(41, 0, 1, 0), summary(42, 1, 0, 0),
                    positive.replace("traps", "missing"), positive.replace("ops=0", "ops=1")):
            with self.assertRaises(RuntimeError):
                audit(bad, "static", 42)
        with self.assertRaises(RuntimeError):
            audit(positive, "static", 43)
        with self.assertRaises(RuntimeError):
            audit(positive, "changed", 42)


class FragmentReports(unittest.TestCase):
    def test_translator_cannot_substitute_a_repeat_for_a_missing_measurement(self):
        row = "opt case=Cas sample=0 ns_baseline=1.5 ns_opt=1.0\n"
        with self.assertRaisesRegex(ValueError, "repeated sample"):
            parse_translator(row * 10)
        with self.assertRaisesRegex(ValueError, "missing or repeated"):
            parse_translator(row.replace("sample=0", "sample=2"))

    def test_pinned_test_executable_rejects_changed_or_missing_input_before_run(self):
        parser = argparse.ArgumentParser()
        add_binary_options(parser)
        with tempfile.TemporaryDirectory() as folder:
            binary = Path(folder) / "host"
            binary.write_bytes(b"original")
            sha = digest(binary)
            args = parser.parse_args(["--test-binary", str(binary), "--test-sha256", sha.upper()])
            self.assertEqual(resolve_binary(args, None), (binary.resolve(), sha))
            binary.write_bytes(b"other")
            with self.assertRaisesRegex(RuntimeError, "test executable SHA-256"):
                resolve_binary(args, None)
            binary.unlink()
            with self.assertRaises(FileNotFoundError):
                resolve_binary(args, None)

    header = f"test {TEST} ... "
    event = "fragment family=scan rva=abc length=3 trips=256 fast=7.5 loops=2.0 jit=1.0 aot=1.1"
    count = "sampling family=scan candidates=5 tried=5 timed=1"
    done = "test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 2 filtered out"
    log = "\n".join([header + event, count, "sampling family=other candidates=1 tried=1 timed=0", done])

    def test_distinct_pe_processes_keep_empty_families_and_attempts(self):
        sample = parse(self.log)
        data = aggregate([sample, sample])
        self.assertEqual(data["candidates"], 12)
        self.assertEqual(data["tried"], 12)
        self.assertEqual(data["timed"], 2)
        self.assertEqual(data["families"]["other"]["timed"], 0)
        self.assertEqual(data["within_2x_jit"], 2)
        self.assertEqual(data["loops_over_jit"]["p90"], 2)
        self.assertAlmostEqual(data["fast_over_loops"]["median"], 3.75)
        self.assertNotIn("rva", sample[0][0])

    def test_refuse_partial_duplicate_malformed_and_wrong_tier_reports(self):
        changes = [(self.done, ""), (self.done, self.done + "\n" + self.done), (self.event, ""),
                   (self.event, self.event + "\n" + self.event), (self.count, ""),
                   (self.count, self.count + "\n" + self.count), ("tried=5", "tried=3"),
                   ("trips=256", "trips=2"), ("timed=1", "timed=0"), ("jit=1.0", "jit=0.0"),
                   ("aot=1.1", "aot=nan"), ("loops=2.0", ""), ("length=3", "length=48")]
        for old, new in changes:
            with self.subTest(old=old, new=new), self.assertRaises(RuntimeError):
                parse(self.log.replace(old, new))


class DifferentialReports(unittest.TestCase):
    def report(self, n):
        binary = dict(passed=bool(n), mismatches=[], critical_mismatches=0, discovered_blocks=5,
                      loop_heads=2, loop_candidates=1, blocks_tested=int(bool(n)), trials_executed=n,
                      loop_multi_trip_trials=n, loop_iterations=2 * n, loop_mismatches=0, loop_declined=0,
                      trials_skipped_mem=4 - n, trials_skipped_unsup=0, loop_trials={"scan": n},
                      loop_families={"scan": 1})
        data = dict(config=dict(trials=4, interp_loops_only=True, strict_nan_payload=True, fp_only=False),
                    binaries_verified=1, binaries=[binary], skipped=[], critical_mismatches=0,
                    blocks_tested=binary["blocks_tested"], trials_executed=n)
        return dict(schema_version=1, command="verify-x86", data=data, ok=bool(n),
                    exit_code=0 if n else 4, error=None if n else "No interpreter loop trials executed")

    def test_completed_and_empty_trials_have_distinct_exit_statuses(self):
        self.assertEqual(parse_loops(self.report(3), 0, 4)["trials_executed"], 3)
        self.assertEqual(parse_loops(self.report(0), 4, 4)["blocks_tested"], 0)
        for n, status in [(0, 0), (3, 4)]:
            with self.assertRaises(RuntimeError):
                parse_loops(self.report(n), status, 4)

    def test_rejects_incomplete_or_divergent_loops(self):
        for key, value in [("loop_mismatches", 1), ("trials_skipped_mem", 0),
                           ("loop_trials", {"scan": 1}), ("loop_multi_trip_trials", 4)]:
            report = self.report(3)
            report["data"]["binaries"][0][key] = value
            with self.assertRaises(RuntimeError):
                parse_loops(report, 0, 4)

    def test_partial_prefixes_count_once(self):
        line = "prefixes sampled=5 scalar=8 vector=4 partial=2 skipped=8\n"
        success = "test result: ok. 1 passed\n"
        self.assertEqual(parse_prefixes(line + success, 0)["partial"], 2)
        for log in (line, 2 * line + success, line.replace("partial=2", "partial=9") + success,
                    line.replace("skipped=8", "skipped=7") + success):
            with self.assertRaises(RuntimeError):
                parse_prefixes(log, 0)

    def test_links_distinguish_completed_transfers_guard_exits_and_skips(self):
        line = ("links heads=4 table=5 rust=2 guard=3 partial=7 refused=4 "
                "unsafe_mem=1 unsupported=1\n")
        success = "test result: ok. 1 passed; 0 failed\n"
        self.assertEqual(parse_links(line + success, 0)["table"], 5)
        for log, status in ((line, 0), (line + success, 1), (2 * line + success, 0),
                            (line + 2 * success, 0), (line.replace("partial=7", "partial=8") + success, 0),
                            (line.replace("guard=3", "guard=4") + success, 0),
                            (line.replace("table=5", "table=4") + success, 0)):
            with self.assertRaises(RuntimeError):
                parse_links(log, status)


if __name__ == "__main__":
    unittest.main()
