"""Offline unit tests for tools/blood_guest_corpus.py caching and env tuning."""

import importlib.util
import os
from pathlib import Path
import sys
import tempfile
import time
import unittest
from unittest import mock


def _load_module():
    mod_path = Path(__file__).resolve().with_name("blood_guest_corpus.py")
    spec = importlib.util.spec_from_file_location("blood_guest_corpus", mod_path)
    assert spec and spec.loader
    mod = importlib.util.module_from_spec(spec)
    sys.modules["blood_guest_corpus"] = mod
    spec.loader.exec_module(mod)
    return mod


bgc = _load_module()


class GuestCorpusCacheTests(unittest.TestCase):
    def test_default_cache_dir_outside_tmp_and_env_override(self):
        with mock.patch.dict(os.environ, {}, clear=False):
            os.environ.pop("PORT_GUEST_CORPUS_CACHE", None)
            d = bgc._default_cache_dir()
            self.assertFalse(d.startswith("/tmp/"), d)
            self.assertIn("port-factory", d)
        with mock.patch.dict(os.environ, {"PORT_GUEST_CORPUS_CACHE": "/var/tmp/custom-gc"}):
            self.assertEqual(bgc._default_cache_dir(), "/var/tmp/custom-gc")

    def test_publish_cache_dir_recovers_from_poisoned_slot(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            slot = root / "slot"
            slot.mkdir()
            # Simulate macOS /tmp reaper removing ready.ok while leaving the .exe behind.
            (slot / "guest.exe").write_bytes(b"stale")
            stage = root / ".stage-1"
            stage.mkdir()
            (stage / "guest.exe").write_bytes(b"fresh")

            bgc._publish_cache_dir(stage, slot, ("guest.exe",))
            self.assertTrue((slot / "ready.ok").is_file())
            self.assertEqual((slot / "guest.exe").read_bytes(), b"fresh")
            self.assertFalse(stage.exists())
            stale_left = [p for p in root.iterdir() if p.name.startswith(".stale-")]
            self.assertEqual(stale_left, [])

    def test_publish_cache_dir_accepts_concurrent_winner(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            slot = root / "slot"
            slot.mkdir()
            (slot / "guest.exe").write_bytes(b"winner")
            (slot / "ready.ok").write_text("ok\n", encoding="ascii")
            old_ts = time.time() - 3600
            os.utime(slot / "ready.ok", (old_ts, old_ts))

            stage = root / ".stage-2"
            stage.mkdir()
            (stage / "guest.exe").write_bytes(b"loser")

            bgc._publish_cache_dir(stage, slot, ("guest.exe",))
            self.assertEqual((slot / "guest.exe").read_bytes(), b"winner")
            self.assertGreater((slot / "ready.ok").stat().st_mtime, old_ts)

    def test_invoke_prewarm_caches_aot_and_invalidates_on_runner_or_pe_change(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            runner = root / "port-runner"
            runner.write_bytes(b"runner-v1")
            runner.chmod(0o755)
            exe = root / "bin/guest.exe"
            exe.parent.mkdir()
            exe.write_bytes(b"MZ" + b"\x00" * 64)
            aot_cache = root / "aot-cache"

            caps = bgc.RunnerCaps(
                path=runner, is_blood=True, has_no_jit=True, has_interp=True,
                has_jit=True, has_aot=True, has_no_aot=True, has_aot_dir=True,
                has_headless=True, has_removable_mount=False, has_aot_only=True,
                has_aot_max_blocks=True, has_report_json=True,
            )
            artifacts = bgc.CompiledArtifacts(exe_name="guest.exe", files={"guest.exe": exe}, cache_hit=True)
            calls: list[dict[str, str]] = []

            def fake_prewarm(c, target_pe, target_aot_dir, env, timeout, log_dir, tag):
                calls.append(dict(env))
                (target_aot_dir / f"{target_pe.stem}.aot").write_bytes(c.path.read_bytes() + target_pe.read_bytes()[:4])
                return None, "ok", 0

            with mock.patch.object(bgc, "_prewarm_single_pe", side_effect=fake_prewarm):
                rk1 = bgc._runner_cache_key(caps)
                # 1. Cold miss: prewarms and disables shader cache worker pool.
                aot1 = root / "run1/aot"
                fail1 = bgc._invoke_prewarm(caps, root, exe, root / "run1", aot1, artifacts, False, 10.0, aot_cache_dir=aot_cache, runner_key=rk1)
                self.assertIsNone(fail1)
                self.assertEqual(len(calls), 1)
                self.assertEqual(calls[0].get("PORT_SHADER_CACHE_JOBS"), "0")
                self.assertTrue((aot1 / "guest.aot").is_file())

                # 2. Warm hit: skips _prewarm_single_pe and copies into isolated dir.
                aot2 = root / "run2/aot"
                fail2 = bgc._invoke_prewarm(caps, root, exe, root / "run2", aot2, artifacts, False, 10.0, aot_cache_dir=aot_cache, runner_key=rk1)
                self.assertIsNone(fail2)
                self.assertEqual(len(calls), 1)
                self.assertEqual((aot2 / "guest.aot").read_bytes(), (aot1 / "guest.aot").read_bytes())
                self.assertNotEqual((aot2 / "guest.aot").stat().st_ino, (aot1 / "guest.aot").stat().st_ino)

                # 3. Runner binary changes -> cache miss.
                runner.write_bytes(b"runner-v2-longer")
                rk2 = bgc._runner_cache_key(caps)
                self.assertNotEqual(rk1, rk2)
                aot3 = root / "run3/aot"
                fail3 = bgc._invoke_prewarm(caps, root, exe, root / "run3", aot3, artifacts, False, 10.0, aot_cache_dir=aot_cache, runner_key=rk2)
                self.assertIsNone(fail3)
                self.assertEqual(len(calls), 2)
                self.assertIn(b"runner-v2", (aot3 / "guest.aot").read_bytes())

                # 4. expect_aot=False bypasses cache even when aot_cache_dir is provided.
                def fake_skip(c, target_pe, target_aot_dir, env, timeout, log_dir, tag):
                    calls.append(dict(env))
                    return None, "skipped", 0

                with mock.patch.object(bgc, "_prewarm_single_pe", side_effect=fake_skip):
                    fail4 = bgc._invoke_prewarm(caps, root, exe, root / "run4", root / "run4/aot", artifacts, False, 10.0, expect_aot=False, aot_cache_dir=aot_cache, runner_key=rk2)
                    self.assertIsNone(fail4)
                    self.assertEqual(len(calls), 3)

    def test_non_gpu_suite_disables_shader_pool_unless_overridden(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            runner = root / "port-runner"
            runner.write_bytes(b"r")
            exe = root / "guest.exe"
            exe.write_bytes(b"MZ")
            caps = bgc.RunnerCaps(
                path=runner, is_blood=True, has_no_jit=True, has_interp=True,
                has_jit=True, has_aot=True, has_no_aot=True, has_aot_dir=True,
                has_headless=True, has_removable_mount=False,
            )
            artifacts = bgc.CompiledArtifacts(exe_name="guest.exe", files={"guest.exe": exe}, cache_hit=True)
            seen: list[str | None] = []

            def fake_run(cmd, cwd, env, timeout):
                seen.append(env.get("PORT_SHADER_CACHE_JOBS"))
                return 0, "ok", "", False

            with mock.patch.object(bgc, "_run_cmd", side_effect=fake_run):
                with mock.patch.dict(os.environ, {}, clear=False):
                    os.environ.pop("PORT_SHADER_CACHE_JOBS", None)
                    bgc._invoke_once(caps, root, exe, root / "w1", root / "w1/aot", "jit", (), artifacts, False, 10.0, suite="wine")
                    bgc._invoke_once(caps, root, exe, root / "w2", root / "w2/aot", "jit", (), artifacts, False, 10.0, suite="gpu")
                    bgc._invoke_once(caps, root, exe, root / "w3", root / "w3/aot", "jit", (), artifacts, False, 10.0, suite="wine", extra_env={"PORT_SHADER_CACHE_JOBS": "2"})
                with mock.patch.dict(os.environ, {"PORT_SHADER_CACHE_JOBS": "4"}):
                    bgc._invoke_once(caps, root, exe, root / "w4", root / "w4/aot", "jit", (), artifacts, False, 10.0, suite="os")

            self.assertEqual(seen, ["0", None, "2", "4"])


if __name__ == "__main__":
    unittest.main()
