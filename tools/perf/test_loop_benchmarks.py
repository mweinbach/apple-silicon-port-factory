"""Fail-closed checks for the interpreter benchmark readers. No compiler or PE needed."""

import math
import struct
import unittest

from bench_nojit import MODES, comparison, live_blocks, read_control, read_times
from bench_pe_loops import TEST, aggregate, parse
from loop_fixtures import SUITES, body, cases, float_bytes, payload_bytes, windows, zlib_control, zlib_files
import sqlite_fixture
import zstd_fixture
from summarize_nojit import combine
from verify_pe_loops import parse_loops, parse_prefixes


class TimingPackets(unittest.TestCase):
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
        for suite in ("sqlite", "compiled"):
            code = windows(16384, 2, suite, 4096)
            self.assertEqual(".globl main\n" in code, suite == "sqlite")
            self.assertEqual(".globl mainCRTStartup\n" in code, suite != "sqlite")
            self.assertEqual(code.count("call bench_sqlite_close"), int(suite == "sqlite"))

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


class FragmentReports(unittest.TestCase):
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


if __name__ == "__main__":
    unittest.main()
