"""Offline unit tests for scripts/build_port_runner.sh shard caching and scheduling."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


SCRIPT = Path(__file__).resolve().with_name("build_port_runner.sh")


def _make_fake_repo(root: Path) -> tuple[Path, Path, Path]:
    """Create a minimal fake workspace + fake blood/xcrun/ar toolchain."""
    (root / "scripts").mkdir(parents=True)
    shutil.copy2(SCRIPT, root / "scripts/build_port_runner.sh")
    blood_dir = root / "blood"
    (blood_dir / "data").mkdir(parents=True)
    (blood_dir / "native/cryptokit").mkdir(parents=True)
    (blood_dir / "native/cryptokit/aspf_cryptokit.swift").write_text("public func ck() {}\n", encoding="utf-8")
    (blood_dir / "native/cryptokit/aspf_tls13.swift").write_text("public func tls() {}\n", encoding="utf-8")
    (blood_dir / "workspace.blood").write_text('Workspace { members: ["packages/*"] }\n', encoding="utf-8")

    # Shared base package + two shards (shard-big has larger leaf source for LPT check)
    for pkg, name, deps, body in [
        ("port-bytes", "port_bytes", [], "pub fn b() -> u64 { 1u64 }\n"),
        ("leaf-small", "leaf_small", ["port_bytes"], "pub fn s() -> u64 { 2u64 }\n"),
        ("leaf-big", "leaf_big", ["port_bytes"], "pub fn big() -> u64 { 3u64 }\n" + ("// pad\n" * 500)),
        ("win32-shard-small", "win32_shard_small", ["leaf_small"], "pub fn entry() {}\n"),
        ("win32-shard-big", "win32_shard_big", ["leaf_big"], "pub fn entry() {}\n"),
    ]:
        pdir = blood_dir / "packages" / pkg
        pdir.mkdir(parents=True)
        dep_lines = "\n".join(f'        Dep {{ name: "{d}" }}' for d in deps)
        (pdir / "package.blood").write_text(
            f'Package {{\n    name: "{name}"\n    version: "0.1.0"\n    deps: [\n{dep_lines}\n    ]\n}}\n',
            encoding="utf-8",
        )
        (pdir / "lib.blood").write_text(body, encoding="utf-8")

    manifest = {
        "schema_version": 1,
        "shards": [
            {
                "id": 0, "domain": "small", "package": "win32-shard-small",
                "namespace": "win32_shard_small", "rt_prefix": "wsmall",
                "packages": [{"pkg": "leaf-small"}],
            },
            {
                "id": 1, "domain": "big", "package": "win32-shard-big",
                "namespace": "win32_shard_big", "rt_prefix": "wbig",
                "packages": [{"pkg": "leaf-big"}],
            },
        ],
    }
    manifest_p = blood_dir / "data/win32_shards.json"
    manifest_p.write_text(json.dumps(manifest), encoding="utf-8")

    bin_dir = root / "bin"
    bin_dir.mkdir()
    log_file = root / "calls.log"

    fake_blood = bin_dir / "blood"
    fake_blood.write_text(
        f"""#!/usr/bin/env bash
set -euo pipefail
if [ "${{1:-}}" = "--version" ]; then
    echo "blood 0.0.26 (fake)"
    exit 0
fi
printf 'blood BLOOD_JOBS=%s BLOOD_CACHE_MAX_GB=%s args=%s\\n' "${{BLOOD_JOBS:-}}" "${{BLOOD_CACHE_MAX_GB:-}}" "$*" >> "{log_file}"
db=""
out=""
cmd=""
while [ $# -gt 0 ]; do
    case "$1" in
        --db) db="$2"; shift 2 ;;
        -o) out="$2"; shift 2 ;;
        check|build|test) cmd="$1"; shift ;;
        *) shift ;;
    esac
done
if [ -n "$db" ]; then
    mkdir -p "$db"
fi
if [ "$cmd" = "build" ] && [ -n "$out" ]; then
    mkdir -p "$(dirname "$out")"
    printf '!<arch>\\nfake-archive\\n' > "$out"
fi
""",
        encoding="utf-8",
    )
    fake_blood.chmod(0o755)

    fake_xcrun = bin_dir / "xcrun"
    fake_xcrun.write_text(
        f"""#!/usr/bin/env bash
set -euo pipefail
printf 'xcrun %s\\n' "$*" >> "{log_file}"
for a in "$@"; do
    case "$a" in
        --show-sdk-path) echo "/fake/sdk"; exit 0 ;;
        --version) echo "fake-tool 1.0"; exit 0 ;;
    esac
done
if [ "${{1:-}}" = "ar" ]; then
    printf '!<arch>\\nfake-ck\\n' > "$3"
    exit 0
fi
if [ "${{1:-}}" = "swiftc" ]; then
    while [ $# -gt 0 ]; do
        if [ "$1" = "-o" ]; then
            printf 'obj' > "$2"
            exit 0
        fi
        shift
    done
fi
if [ "${{1:-}}" = "clang" ] || [ "${{3:-}}" = "clang" ]; then
    while [ $# -gt 0 ]; do
        if [ "$1" = "-o" ]; then
            printf 'stub-obj' > "$2"
            exit 0
        fi
        shift
    done
fi
exit 0
""",
        encoding="utf-8",
    )
    fake_xcrun.chmod(0o755)

    fake_ar = bin_dir / "ar"
    fake_ar.write_text(
        "#!/usr/bin/env bash\nprintf '!<arch>\\nfake-stub\\n' > \"$2\"\n",
        encoding="utf-8",
    )
    fake_ar.chmod(0o755)

    return root / "scripts/build_port_runner.sh", bin_dir, log_file


class BuildPortRunnerTests(unittest.TestCase):
    def _run(self, script: Path, bin_dir: Path, *args: str, env_extra: dict[str, str] | None = None):
        env = dict(os.environ)
        env["PATH"] = f"{bin_dir}:{env.get('PATH', '')}"
        env["BLOOD"] = str(bin_dir / "blood")
        env["CC"] = "/usr/bin/true"
        env.pop("BLOOD_JOBS", None)
        env.pop("BLOOD_CACHE_MAX_GB", None)
        if env_extra:
            env.update(env_extra)
        return subprocess.run(
            ["bash", str(script), *args],
            text=True,
            capture_output=True,
            env=env,
            timeout=30,
        )

    def test_caches_unchanged_shards_and_invalidates_on_transitive_edit(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            script, bin_dir, log = _make_fake_repo(root)
            out_dir = root / "prebuilt"
            db1 = root / "db1"

            # 1. Cold build: builds both shards + cryptokit, bounds BLOOD_JOBS on workers.
            r1 = self._run(script, bin_dir, "--release", "--shards-only", "--shard-jobs", "2", "--db", str(db1), "-o", str(out_dir))
            self.assertEqual(r1.returncode, 0, r1.stderr)
            self.assertIn("build=2, cached=0", r1.stderr)
            calls1 = log.read_text(encoding="utf-8")
            self.assertEqual(calls1.count("build packages/win32-shard-"), 2)
            self.assertEqual(calls1.count("xcrun swiftc -parse-as-library"), 1)
            # Worker BLOOD_JOBS should be explicitly populated (not empty) when parallel.
            for ln in calls1.splitlines():
                if "build packages/win32-shard-" in ln:
                    self.assertNotIn("BLOOD_JOBS= ", ln, ln)

            # 2. Warm build with a brand-new DB: skips warm check, both shards, and cryptokit!
            log.write_text("", encoding="utf-8")
            db2 = root / "db2"
            r2 = self._run(script, bin_dir, "--release", "--shards-only", "--shard-jobs", "2", "--db", str(db2), "-o", str(out_dir))
            self.assertEqual(r2.returncode, 0, r2.stderr)
            self.assertIn("build=0, cached=2", r2.stderr)
            self.assertIn("cached libaspf_cryptokit.a", r2.stderr)
            calls2 = log.read_text(encoding="utf-8")
            self.assertNotIn("check packages/", calls2)
            self.assertNotIn("build packages/win32-shard-", calls2)
            self.assertNotIn("xcrun swiftc -parse-as-library", calls2)

            # 3. Edit only leaf-small: rebuilds ONLY wsmall, keeps wbig and cryptokit cached!
            (root / "blood/packages/leaf-small/lib.blood").write_text("pub fn s() -> u64 { 99u64 }\n", encoding="utf-8")
            log.write_text("", encoding="utf-8")
            r3 = self._run(script, bin_dir, "--release", "--shards-only", "--shard-jobs", "2", "--db", str(db2), "-o", str(out_dir))
            self.assertEqual(r3.returncode, 0, r3.stderr)
            self.assertIn("build=1, cached=1", r3.stderr)
            calls3 = log.read_text(encoding="utf-8")
            self.assertIn("build packages/win32-shard-small", calls3)
            self.assertNotIn("build packages/win32-shard-big", calls3)

            # 4. --rebuild-shards forces rebuilding both shards and cryptokit.
            log.write_text("", encoding="utf-8")
            r4 = self._run(script, bin_dir, "--release", "--shards-only", "--rebuild-shards", "--shard-jobs", "1", "--db", str(db2), "-o", str(out_dir))
            self.assertEqual(r4.returncode, 0, r4.stderr)
            self.assertIn("build=2, cached=0", r4.stderr)
            calls4 = log.read_text(encoding="utf-8").splitlines()
            # LPT order: wbig must be built before wsmall when running sequentially.
            build_lines = [ln for ln in calls4 if "build packages/win32-shard-" in ln]
            self.assertEqual(len(build_lines), 2)
            self.assertIn("win32-shard-big", build_lines[0])
            self.assertIn("win32-shard-small", build_lines[1])

            # 5. --skip-shards succeeds when archives exist and fails if one is missing.
            log.write_text("", encoding="utf-8")
            r5 = self._run(script, bin_dir, "--release", "--skip-shards", "--shards-out", str(out_dir), "--db", str(db2), "-o", str(root / "runner"))
            self.assertEqual(r5.returncode, 0, r5.stderr)
            self.assertNotIn("build packages/win32-shard-", log.read_text(encoding="utf-8"))
            self.assertIn("build port_runner_cli.main", log.read_text(encoding="utf-8"))
            (out_dir / "libwsmall.a").unlink()
            r6 = self._run(script, bin_dir, "--release", "--skip-shards", "--shards-out", str(out_dir), "--db", str(db2))
            self.assertNotEqual(r6.returncode, 0)
            self.assertIn("libwsmall.a", r6.stderr)


if __name__ == "__main__":
    unittest.main()
