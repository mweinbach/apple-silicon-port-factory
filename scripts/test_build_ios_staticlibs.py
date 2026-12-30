"""Offline unit tests for scripts/build_ios_staticlibs.sh pruning and caching."""

import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


SCRIPT = Path(__file__).resolve().with_name("build_ios_staticlibs.sh")


def _make_fake_repo(root: Path) -> tuple[Path, Path, Path]:
    (root / "scripts").mkdir(parents=True)
    shutil.copy2(SCRIPT, root / "scripts/build_ios_staticlibs.sh")
    blood_dir = root / "blood"
    (blood_dir / "native/cryptokit").mkdir(parents=True)
    (blood_dir / "native/cryptokit/aspf_cryptokit.swift").write_text("public func ck() {}\n", encoding="utf-8")
    (blood_dir / "native/cryptokit/aspf_tls13.swift").write_text("public func tls() {}\n", encoding="utf-8")
    (blood_dir / "workspace.blood").write_text('Workspace { members: ["packages/*"] }\n', encoding="utf-8")

    pkgs = [
        ("port-bytes", "port_bytes", [], ""),
        ("port-runner", "port-runner", ["port_bytes"], 'ffi: Ffi { common: Link { frameworks: ["Metal"] libs: ["z"] } }'),
        ("port-ios-host", "port_ios_host", ["port-runner"], ""),
        ("unused-pkg", "unused_pkg", [], 'ffi: Ffi { common: Link { frameworks: ["ShouldNotAppear"] } }'),
        ("win32-shard-kernel", "win32_shard_kernel", ["port_bytes"], ""),
        ("win32-shard-ntdll", "win32_shard_ntdll", ["port_bytes"], ""),
    ]
    for pdir_name, name, deps, extra in pkgs:
        pdir = blood_dir / "packages" / pdir_name
        pdir.mkdir(parents=True)
        dep_lines = "\n".join(f'        Dep {{ name: "{d}" }}' for d in deps)
        (pdir / "package.blood").write_text(
            f'Package {{\n    name: "{name}"\n    version: "0.1.0"\n    deps: [\n{dep_lines}\n    ]\n    {extra}\n}}\n',
            encoding="utf-8",
        )
        (pdir / "lib.blood").write_text("pub fn f() {}\n", encoding="utf-8")

    bin_dir = root / "bin"
    bin_dir.mkdir()
    log_file = root / "calls.log"
    fake_blood = bin_dir / "blood"
    fake_blood.write_text(
        f"""#!/usr/bin/env bash
set -euo pipefail
if [ "${{1:-}}" = "--version" ]; then echo "blood 0.0.26 (fake)"; exit 0; fi
printf 'blood BLOOD_JOBS=%s args=%s\\n' "${{BLOOD_JOBS:-}}" "$*" >> "{log_file}"
db=""; out=""; cmd=""
while [ $# -gt 0 ]; do
    case "$1" in
        --db) db="$2"; shift 2 ;;
        -o) out="$2"; shift 2 ;;
        check|build) cmd="$1"; shift ;;
        *) shift ;;
    esac
done
[ -n "$db" ] && mkdir -p "$db"
if [ "$cmd" = "build" ] && [ -n "$out" ]; then
    mkdir -p "$(dirname "$out")"
    printf '!<arch>\\nfake\\n' > "$out"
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
        --show-sdk-path) echo "/fake/iphoneos"; exit 0 ;;
        --version) echo "fake-clang 1.0"; exit 0 ;;
    esac
done
if [ "${{1:-}}" = "ar" ]; then
    printf '!<arch>\\nfake-a\\n' > "$3"
    exit 0
fi
if [ "${{1:-}}" = "nm" ]; then exit 0; fi
while [ $# -gt 0 ]; do
    if [ "$1" = "-o" ]; then printf 'obj' > "$2"; exit 0; fi
    shift
done
""",
        encoding="utf-8",
    )
    fake_xcrun.chmod(0o755)
    return root / "scripts/build_ios_staticlibs.sh", bin_dir, log_file


class BuildIosStaticlibsTests(unittest.TestCase):
    def _run(self, script: Path, bin_dir: Path, *args: str):
        env = dict(os.environ)
        env["PATH"] = f"{bin_dir}:{env.get('PATH', '')}"
        env["BLOOD"] = str(bin_dir / "blood")
        env.pop("BLOOD_JOBS", None)
        return subprocess.run(["bash", str(script), *args], text=True, capture_output=True, env=env, timeout=30)

    def test_shadow_prunes_to_closure_and_emits_flags(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            script, bin_dir, _ = _make_fake_repo(root)
            out_dir = root / "out"
            r = self._run(script, bin_dir, "--core", "--core-pkg", "port-ios-host", "--strip-only", "--out-dir", str(out_dir))
            self.assertEqual(r.returncode, 0, r.stderr)
            self.assertIn("pruned shadow workspace to 3 / 6 package(s)", r.stderr)
            flags = (out_dir / "ios_link_flags.txt").read_text(encoding="utf-8")
            self.assertIn("Metal", flags)
            self.assertIn("-lz", flags)
            self.assertNotIn("ShouldNotAppear", flags)

    def test_parallel_shards_and_cryptokit_caching(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            script, bin_dir, log = _make_fake_repo(root)
            out_dir = root / "out"
            db = root / "db"
            r1 = self._run(script, bin_dir, "--shards", "wkernel,wntdll", "--no-stubs", "--shard-jobs", "2", "--db", str(db), "--out-dir", str(out_dir))
            self.assertEqual(r1.returncode, 0, r1.stderr)
            self.assertIn("build=2, cached=0", r1.stderr)
            c1 = log.read_text(encoding="utf-8")
            self.assertEqual(c1.count("build packages/win32-shard-"), 2)
            self.assertEqual(c1.count("xcrun swiftc -parse-as-library"), 1)
            for ln in c1.splitlines():
                if "build packages/win32-shard-" in ln:
                    self.assertNotIn("BLOOD_JOBS= ", ln, ln)

            # Second run hits stamp cache for both shards and CryptoKit.
            log.write_text("", encoding="utf-8")
            r2 = self._run(script, bin_dir, "--shards", "wkernel,wntdll", "--no-stubs", "--shard-jobs", "2", "--db", str(db), "--out-dir", str(out_dir))
            self.assertEqual(r2.returncode, 0, r2.stderr)
            self.assertIn("build=0, cached=2", r2.stderr)
            self.assertIn("cached libaspf_cryptokit.a", r2.stderr)
            self.assertNotIn("build packages/win32-shard-", log.read_text(encoding="utf-8"))
            self.assertNotIn("xcrun swiftc -parse-as-library", log.read_text(encoding="utf-8"))


if __name__ == "__main__":
    unittest.main()
