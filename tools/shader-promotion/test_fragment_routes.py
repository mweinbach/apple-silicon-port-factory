import contextlib
import hashlib
import io
import json
from pathlib import Path
import tempfile
import unittest

import fragment_routes as routes


def event(reason=0, key="a", grid=(18, 2, 1)):
    choice = "true" if reason == 0 else "false"
    return (
        f"[2026-01-06T01:20:42.032Z DEBUG d3d::fragment_filters] shader={key * 32}"
        f" selected={choice} reason={reason} grid={list(grid)}\n"
    ).encode("ascii")


class Routes(unittest.TestCase):
    def test_one_process(self):
        content = (
            b"RUST_LOG=warn,d3d::fragment_filters=debug\n\xfe\n"
            + event() * 2
            + event(9, grid=(0, 2, 3))
            + event(9, grid=(0, 0, 0))
            + event(12, "b")
            + event(14)
        )
        report = routes.summarize(io.BytesIO(content))
        self.assertEqual(report["log_sha256"], hashlib.sha256(content).hexdigest())
        self.assertEqual(report["reports"], 6)
        a, b = (report["shaders"][key * 32] for key in "ab")
        self.assertEqual((a["reports"], a["selected"], a["ordinary_nonempty"], a["empty"]),
                         (5, 2, 1, 2))
        self.assertEqual((b["reports"], b["selected"], b["ordinary_nonempty"], b["empty"]),
                         (1, 0, 1, 0))
        self.assertEqual(a["reasons"]["14"], {"name": "no live mips", "reports": 1})
        self.assertNotIn("12", a["reasons"])

    def test_v1_reasons_and_grid_words(self):
        for reason in range(19):
            grid = (0xFFFF_FFFF, 0 if reason == 9 else 2, 1)
            self.assertEqual(routes.parse(event(reason, grid=grid)), ("a" * 32, reason, grid))

    def test_malformed_row_does_not_disappear(self):
        for line in (
            event(19), event(9), event(grid=(0, 1, 1)), event(1, grid=(1, 0, 1)),
            event(grid=(1 << 32, 1, 1)), event(grid=(1, 1)), event(grid=(-1, 2, 1)),
            event(2).replace(b"false", b"true"), event().replace(b"true", b"false"),
            event(key="g"), event().replace(b"aaa", b"aa", 1), event().rstrip(),
            event().replace(b"DEBUG", b"WARN "), event().split(b" selected")[0],
            event().replace(b"18,", b"018,"), event()[:-1] + event(),
            event().replace(b"reason=0", b"reason=00"), b"ignored " + event(),
        ):
            with self.subTest(line=line):
                with self.assertRaisesRegex(ValueError, "line 2"):
                    routes.summarize(io.BytesIO(event() + line))

    def test_no_reports_is_inconclusive(self):
        with tempfile.TemporaryDirectory() as d:
            file = Path(d) / "launch.log"
            for data, status in [(b"boot\n", 1), (event(7), 0)]:
                file.write_bytes(data)
                stdout, stderr = io.StringIO(), io.StringIO()
                with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
                    self.assertEqual(routes.main([str(file)]), status)
                self.assertEqual(json.loads(stdout.getvalue())["reports"], 1 - status)
                self.assertEqual(bool(stderr.getvalue()), bool(status))


if __name__ == "__main__":
    unittest.main()
