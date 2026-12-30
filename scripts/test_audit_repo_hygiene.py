"""Offline unit tests for scripts/audit_repo_hygiene.sh single-pass scanner."""

from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


SCRIPT = Path(__file__).resolve().with_name("audit_repo_hygiene.sh")


def _init_repo(root: Path) -> None:
    subprocess.run(["git", "init", "-q"], cwd=root, check=True)
    subprocess.run(["git", "config", "user.email", "test@example.com"], cwd=root, check=True)
    subprocess.run(["git", "config", "user.name", "Test"], cwd=root, check=True)
    (root / "scripts").mkdir(parents=True, exist_ok=True)
    shutil.copy2(SCRIPT, root / "scripts/audit_repo_hygiene.sh")
    (root / "AGENTS.md").write_text("# Agents\n", encoding="utf-8")
    (root / "CLAUDE.md").symlink_to("AGENTS.md")
    (root / "GEMINI.md").symlink_to("AGENTS.md")
    for lic in ("LICENSE-MIT", "LICENSE-APACHE", "LICENSE-LGPL-2.1", "THIRD_PARTY_NOTICES.md"):
        (root / lic).write_text("ok\n", encoding="utf-8")
    (root / "db").mkdir()
    (root / "db/stub_inventory.tsv").write_text(
        "dll\tapi\tkind\tfile\tline\tdetail\n", encoding="utf-8"
    )
    (root / "blood/packages/core").mkdir(parents=True)
    (root / "blood/packages/core/package.blood").write_text(
        'Package { name: "core_pkg" version: "0.1.0" }\n', encoding="utf-8"
    )
    (root / "blood/packages/win32-foo").mkdir(parents=True)
    (root / "blood/packages/win32-foo/package.blood").write_text(
        'Package { name: "win32_foo" version: "0.1.0" }\n', encoding="utf-8"
    )
    (root / "blood/packages/win32-foo/wine.blood").write_text(
        "// SPDX-License-Identifier: LGPL-2.1-or-later\n"
        "// Derived from Wine project authors\n"
        "pub const FOO_TAG: u64 = 0x1100_0000_0000_0000u64\n"
        "pub const FOO_TAG_BYTE: u8 = 0x11u8\n",
        encoding="utf-8",
    )
    subprocess.run(["git", "add", "."], cwd=root, check=True)
    subprocess.run(["git", "commit", "-q", "-m", "init"], cwd=root, check=True)


def _run_audit(root: Path, *args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["bash", "scripts/audit_repo_hygiene.sh", *args],
        cwd=root,
        text=True,
        capture_output=True,
        timeout=30,
    )


class AuditRepoHygieneTests(unittest.TestCase):
    def test_clean_repo_and_binary_file_ignored(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _init_repo(root)
            prebuilt = root / "blood/packages/port-runner/prebuilt"
            prebuilt.mkdir(parents=True)
            # Binary payload containing marker text after NUL header must be skipped.
            (prebuilt / "libwkernel.a").write_bytes(
                b"!<arch>\n\x00" + b"SPDX-License-Identifier: GPL-3.0\n"
            )
            res = _run_audit(root)
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)
            self.assertIn("1 LGPL-2.1-or-later file(s)", res.stdout)

    def test_catches_boundary_metal_tag_lgpl_and_paths(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _init_repo(root)
            (root / "blood/packages/core/bad.blood").write_text(
                "// CGDisplaySetDisplayMode ok in comment\n"
                "fn x() { let a = 0x1400_0001; let s = \"CGDisplaySetDisplayMode\" }\n"
                "// CodeWeavers outside win32\n",
                encoding="utf-8",
            )
            (root / "blood/packages/win32-bar").mkdir(parents=True)
            (root / "blood/packages/win32-bar/package.blood").write_text(
                'Package { name: "win32_bar" // Metal ok in comment\n  deps: [Dep { name: "port_metal4" }] }\n',
                encoding="utf-8",
            )
            (root / "blood/packages/win32-bar/lib.blood").write_text(
                "pub const BAR_TAG: u64 = 0x1100_0000_0000_0000u64\n"
                "pub const BAR_TAG_BYTE: u8 = 0x22u8\n",
                encoding="utf-8",
            )
            (root / "blood/packages/win32-bar/missing_spdx.blood").write_text(
                "// Ported from Wine without SPDX header\n// LGPL\n",
                encoding="utf-8",
            )
            (root / "notes.txt").write_text(
                "ok=/Users/alice/x bad=" + "/Users/" + "jdoe/secret\n",
                encoding="utf-8",
            )
            subprocess.run(["git", "add", "."], cwd=root, check=True)
            res = _run_audit(root)
            self.assertEqual(res.returncode, 1, res.stdout)
            self.assertIn("banned display/fullscreen API", res.stdout)
            self.assertIn("hardcoded AW2 guest VA literal", res.stdout)
            self.assertIn("jdoe", res.stdout)
            self.assertNotIn("alice", res.stdout)
            self.assertIn("port_metal4", res.stdout)
            self.assertIn("duplicate top-byte tag 0x11", res.stdout)
            self.assertIn("disagrees with BAR_TAG", res.stdout)
            self.assertIn("CodeWeavers outside win32", res.stdout)
            self.assertIn("missing // SPDX-License-Identifier: LGPL-2.1-or-later", res.stdout)

    def test_staged_mode_only_scans_staged_paths_in_step5(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _init_repo(root)
            (root / "tracked.txt").write_text("/Users/" + "jdoe/x\n", encoding="utf-8")
            subprocess.run(["git", "add", "tracked.txt"], cwd=root, check=True)
            subprocess.run(["git", "commit", "-q", "-m", "bad"], cwd=root, check=True)
            # Clean staged file: step 5 should pass under --staged.
            (root / "clean.txt").write_text("hello\n", encoding="utf-8")
            subprocess.run(["git", "add", "clean.txt"], cwd=root, check=True)
            res = _run_audit(root, "--staged")
            self.assertEqual(res.returncode, 0, res.stdout + res.stderr)

    def test_rejects_gpl_spdx_even_inside_win32_and_allowlist(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            _init_repo(root)
            pm = root / "blood/packages/port-manifest"
            pm.mkdir(parents=True)
            (pm / "api_sets.blood").write_text(
                "// SPDX-License-Identifier: GPL-2.0-only\n", encoding="utf-8"
            )
            res = _run_audit(root)
            self.assertEqual(res.returncode, 1, res.stdout)
            self.assertIn("forbidden GPL SPDX header", res.stdout)


if __name__ == "__main__":
    unittest.main()
