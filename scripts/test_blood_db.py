"""Offline unit tests for scripts/blood_db.sh and tools/opsdb.sh."""

import os
from pathlib import Path
import subprocess
import tempfile
import time
import unittest


SCRIPT = Path(__file__).resolve().with_name("blood_db.sh")


class BloodDbHelperTests(unittest.TestCase):
    def _run(self, *args: str, env_extra: dict[str, str] | None = None) -> subprocess.CompletedProcess[str]:
        env = dict(os.environ)
        env["BLOOD"] = "/nonexistent/blood"
        if env_extra:
            env.update(env_extra)
        return subprocess.run(
            ["bash", str(SCRIPT), *args],
            text=True,
            capture_output=True,
            env=env,
            timeout=15,
        )

    def test_path_isolates_repos_profiles_and_slots(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            tmp = root / "tmp"
            r1 = root / "wt1"
            r2 = root / "wt2"
            r1.mkdir()
            r2.mkdir()
            tmp.mkdir()
            env = {"ASPF_BLOOD_TMP": str(tmp)}

            p_check_1 = self._run("path", "check", "--repo", str(r1), env_extra=env)
            p_lint_1 = self._run("path", "lint", "--repo", str(r1), env_extra=env)
            p_slot_1 = self._run("path", "test", "--slot", "w1", "--repo", str(r1), env_extra=env)
            p_check_2 = self._run("path", "check", "--repo", str(r2), env_extra=env)

            for r in (p_check_1, p_lint_1, p_slot_1, p_check_2):
                self.assertEqual(r.returncode, 0, r.stderr)

            vals = {r.stdout.strip() for r in (p_check_1, p_lint_1, p_slot_1, p_check_2)}
            self.assertEqual(len(vals), 4)
            self.assertTrue(p_slot_1.stdout.strip().endswith("/test--w1"))
            self.assertNotIn("blood/.blood", p_check_1.stdout)

    def test_rejects_invalid_profile_and_slot(self):
        with tempfile.TemporaryDirectory() as td:
            for bad in ("../evil", "a/b", "", "bad space"):
                r = self._run("path", bad, "--repo", td)
                self.assertNotEqual(r.returncode, 0)
            r = self._run("path", "check", "--slot", "../x", "--repo", td)
            self.assertNotEqual(r.returncode, 0)

    def test_clean_and_prune(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            tmp = root / "tmp"
            cur = root / "cur"
            dead = root / "dead"
            old = root / "old"
            for d in (tmp, cur, dead, old):
                d.mkdir()
            env = {"ASPF_BLOOD_TMP": str(tmp)}

            # Populate stores with --mkdir
            cur_db = Path(self._run("path", "check", "--repo", str(cur), "--mkdir", env_extra=env).stdout.strip())
            dead_db = Path(self._run("path", "check", "--repo", str(dead), "--mkdir", env_extra=env).stdout.strip())
            old_db = Path(self._run("path", "check", "--repo", str(old), "--mkdir", env_extra=env).stdout.strip())
            # Also create matching opsdb port-factory dir + binary for dead checkout
            dead_tag = dead_db.parent.name.removeprefix("aspf-db-")
            pf_dir = tmp / f"aspf-port-factory-db-{dead_tag}"
            (pf_dir / "k2-cache").mkdir(parents=True)
            (pf_dir / "k2-cache/checkout-root.main").write_text(str(dead / "blood"), encoding="utf-8")
            pf_bin = tmp / f"aspf-port-factory-db-{dead_tag}-port-factory"
            pf_bin.write_text("#!/bin/sh\n", encoding="utf-8")

            # Remove dead checkout and age old checkout's store by 10 days
            dead.rmdir()
            ten_days_ago = time.time() - 10 * 86400
            for target in (old_db, old_db.parent / ".checkout-root", old_db.parent):
                os.utime(target, (ten_days_ago, ten_days_ago))

            dry = self._run("prune", "--repo", str(cur), "--max-age-days", "7", "--dry-run", "--no-shared-cache", env_extra=env)
            self.assertEqual(dry.returncode, 0, dry.stderr)
            self.assertTrue(dead_db.exists())
            self.assertTrue(old_db.exists())

            pr = self._run("prune", "--repo", str(cur), "--max-age-days", "7", "--no-shared-cache", env_extra=env)
            self.assertEqual(pr.returncode, 0, pr.stderr)
            self.assertTrue(cur_db.exists())
            self.assertFalse(dead_db.parent.exists())
            self.assertFalse(old_db.parent.exists())
            self.assertFalse(pf_dir.exists())
            self.assertFalse(pf_bin.exists())

            cl = self._run("clean", "--repo", str(cur), env_extra=env)
            self.assertEqual(cl.returncode, 0, cl.stderr)
            self.assertFalse(cur_db.parent.exists())

    def test_opsdb_prefers_local_out_port_factory(self):
        opsdb_src = Path(__file__).resolve().parent.parent / "tools/opsdb.sh"
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            (root / "tools").mkdir()
            (root / "out").mkdir()
            opsdb = root / "tools/opsdb.sh"
            opsdb.write_text(opsdb_src.read_text(encoding="utf-8"), encoding="utf-8")
            opsdb.chmod(0o755)
            fake = root / "out/port-factory"
            fake.write_text("#!/bin/sh\necho local-out-pf \"$@\"\n", encoding="utf-8")
            fake.chmod(0o755)
            env = {k: v for k, v in os.environ.items() if k not in ("PORT_FACTORY", "PORT_FACTORY_REBUILD")}
            r = subprocess.run([str(opsdb), "stats"], text=True, capture_output=True, env=env, timeout=10)
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertEqual(r.stdout.strip(), "local-out-pf stats")


if __name__ == "__main__":
    unittest.main()
