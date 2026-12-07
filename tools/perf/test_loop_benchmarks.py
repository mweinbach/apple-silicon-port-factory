"""Fail-closed checks for the interpreter benchmark readers. No compiler or PE needed."""

import math
import struct
import unittest

from bench_nojit import comparison, live_blocks, read_control, read_times
from bench_pe_loops import TEST, aggregate, parse
from loop_fixtures import SUITES, body, cases, float_bytes, payload_bytes, zlib_control, zlib_files
import zstd_fixture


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


if __name__ == "__main__":
    unittest.main()
