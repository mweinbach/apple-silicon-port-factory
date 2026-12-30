"""Offline tests of the actual entry points in a disposable checkout."""

import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]


class DevelopmentCommands(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.repo = Path(temporary.name) / "checkout with spaces"
        for name in ("dev", "tools/opsdb.sh", "scripts/blood_db.sh", "scripts/build_port_factory.sh"):
            dest = self.repo / name
            dest.parent.mkdir(exist_ok=True, parents=True)
            shutil.copy2(ROOT / name, dest)
        native = self.repo / "blood/packages/demo/native"
        native.mkdir(parents=True)
        (self.repo / "blood/workspace.blood").write_text("// test workspace\n")
        (native.parent / "package.blood").write_text('Package { name: "demo" }\n')
        self.source = native.parent / "demo.blood"
        self.source.write_text("// demo\n")
        self.bridge = native / "native.c"
        self.bridge.write_text("// bridge\n")
        fake = self.repo / "blood-test"
        fake.write_text(
            """#!/bin/sh
set -eu
if [ "$1" = --version ]; then echo 'test compiler'; exit 0; fi
[ "$1" = --db ] && [ "$2" = "$BLOOD_DB" ] || exit 9
printf '%s\\n' "$2" >> "$LOG"
shift 2
if [ "$1" = build ]; then
    while [ "$1" != -o ]; do shift; done
    printf '%s\\n' '#!/bin/sh' 'echo factory "$@"' > "$2"
    if [ -n "${FAIL:-}" ]; then exit 7; fi
else
    echo "$@"
fi
"""
        )
        fake.chmod(0o755)
        self.log = self.repo / "calls"
        self.env = {
            "PATH": os.environ["PATH"],
            "HOME": str(self.repo),
            "BLOOD": str(fake),
            "LOG": str(self.log),
            "ASPF_BLOOD_TMP": str(self.repo / "compiler stores"),
            "ASPF_DB_SLOT": "fixture",
        }

    def dev(self, *args, ok=True):
        result = subprocess.run(
            [str(self.repo / "dev"), *args],
            cwd=self.repo.parent,
            env=self.env,
            capture_output=True,
            text=True,
            timeout=20,
        )
        self.assertEqual(result.returncode == 0, ok, result.stderr)
        return result.stdout.strip()

    def test_checkout_and_profile_own_the_store(self):
        self.assertEqual(self.dev("test", "demo", "-k", "one case"), "test packages/demo -k one case")
        self.assertEqual(self.dev("check", "demo"), "check packages/demo")
        self.assertEqual(self.dev("lint", "packages/demo/demo.blood"), "lint packages/demo/demo.blood")
        stores = [Path(s) for s in self.log.read_text().splitlines()]
        self.assertEqual([s.name for s in stores], ["test--fixture", "check--fixture", "lint--fixture"])
        self.assertEqual(len({s.parent for s in stores}), 1)
        for extra in ("packages/demo", "--db=elsewhere", "--release"):
            self.dev("test", "demo", extra, ok=False)
        self.assertEqual(len(self.log.read_text().splitlines()), 3)

    def test_factory_stamp_and_failed_build(self):
        for _ in range(2):
            self.assertEqual(self.dev("doctor"), "factory doctor --repo .")
        self.assertEqual(len(self.log.read_text().splitlines()), 1)
        self.bridge.write_text("// changed native bridge\n")
        self.dev("doctor")
        self.assertEqual(len(self.log.read_text().splitlines()), 2)
        self.source.write_text("// changed Blood source\n")
        binary = self.repo / "out/port-factory"
        before = binary.stat()
        self.env["FAIL"] = "1"
        self.dev("doctor", ok=False)
        self.assertEqual(binary.stat().st_ino, before.st_ino)
        self.assertFalse(list(binary.parent.glob(".port-factory.*")))
        del self.env["FAIL"]
        self.dev("doctor")
        calls = self.log.read_text().splitlines()
        self.assertEqual(len(calls), 4)
        self.assertTrue(all(p.endswith("/opt-s--fixture") for p in calls))

    def test_output_is_fresh_and_preview_leaves_evidence_alone(self):
        first = Path(self.dev("out", "captures", "sample"))
        other = Path(self.dev("out", "captures", "sample"))
        self.assertNotEqual(first, other)
        self.assertEqual(first.parent, self.repo.resolve() / "out/captures")
        capture = first / "evidence"
        capture.write_text("keep")
        self.dev("clean", "--dry-run")
        self.dev("clean", ok=False)
        self.dev("out", "captures", "../escape", ok=False)
        self.dev("out", "no-such-category", "sample", ok=False)
        (self.repo / "out/cache").symlink_to(other, target_is_directory=True)
        self.dev("out", "cache", "sample", ok=False)
        self.assertEqual(capture.read_text(), "keep")


if __name__ == "__main__":
    unittest.main()
