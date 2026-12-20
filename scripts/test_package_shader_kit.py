"""Host checks for portable shader kit inventories and archive integrity."""

import gzip
import hashlib
import os
import struct
import subprocess
import sys
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import package_shader_kit as kit


def ar_member(name, payload):
    header = f"{name:<16}{0:<12}{0:<6}{0:<6}{0:<8}{len(payload):<10}\x60\n".encode()
    return header + payload + (b"\n" if len(payload) % 2 else b"")


def host_object(*, platform=1, target=27 << 16, repeats=1):
    command = struct.pack("<6I", 0x32, 24, platform, target, 0x001B0300, 0)
    return (struct.pack("<8I", 0xFEEDFACF, 0x0100000C, 0, 1, repeats, len(command) * repeats, 0, 0)
            + command * repeats)


def manifest(names):
    return "".join(f"{'0' * 64}  {name}\n" for name in sorted(names))


class ShaderKitPackage(unittest.TestCase):
    def test_closed_inventory(self):
        for valid in (kit.FULL_KIT, kit.FULL_KIT | kit.DRIVERS):
            self.assertEqual(set(kit.inventory(manifest(valid))), valid)
        for names in (
            kit.FULL_KIT - {"shader_inputs"},
            kit.FULL_KIT - {"libport_loader.a"},
            kit.FULL_KIT | {"moltenvk/sealed/libMoltenVK.dylib"},
            (kit.FULL_KIT | kit.DRIVERS) - {"moltenvk/capture/MoltenVK-notices.txt"},
            kit.FULL_KIT | {"../extra"},
            kit.FULL_KIT | {"/outside"},
            kit.FULL_KIT | {"PORT-FACTORY"},
        ):
            with self.subTest(names=names), self.assertRaises(ValueError):
                kit.inventory(manifest(names))
        with self.assertRaisesRegex(ValueError, "duplicate"):
            kit.inventory(manifest(kit.FULL_KIT) + manifest({"port-runner"}))

    def test_static_host_is_a_link_input_only(self):
        self.assertIn("libport_loader.a", kit.FULL_KIT)
        self.assertFalse(kit.executable("bin/libport_loader.a"))
        self.assertNotIn("libport_loader.a", kit.COMPILERS)

    def test_native_symbol_scan_rejects_skipped_and_truncated_members(self):
        with tempfile.TemporaryDirectory() as scratch:
            host = Path(scratch) / "libport_loader.a"
            prefix = b"!<arch>\n" + ar_member("#1/12", b"__.SYMDEF\0\0\0" + bytes(8))
            obj = host_object()
            native = prefix + ar_member("#1/6", b"host.o" + obj)
            host.write_bytes(native)
            with host.open("rb") as stream:
                kit.check_host_objects(stream)
            for invalid in (
                prefix,
                native[:-1],
                native + b"bad header",
                native + ar_member("#1/50", obj),
                native + ar_member("short.o", obj[:16]),
                native + ar_member("x86.o", obj[:4] + struct.pack("<I", 0x01000007) + obj[8:]),
                native + ar_member("exe", obj[:12] + struct.pack("<I", 2) + obj[16:]),
                native + ar_member("ir.bc", b"BC\xc0\xde" + bytes(28)),
                native + ar_member("__.SYMDEF", b"BC\xc0\xde" + bytes(28)),
            ):
                with self.subTest(tail=invalid[-40:]), self.assertRaises(ValueError):
                    host.write_bytes(invalid)
                    kit.check_static_host(host)

    def test_all_objects_must_support_the_macos_link_target(self):
        with tempfile.TemporaryDirectory() as scratch:
            host = Path(scratch) / "libport_loader.a"
            prefix = b"!<arch>\n" + ar_member("host.o", host_object(target=11 << 16))
            for obj in (host_object(platform=2), host_object(target=(27 << 16) + 1),
                        host_object(target=0), host_object(repeats=0), host_object(repeats=2),
                        host_object()[:32] + struct.pack("<I", 0x24) + host_object()[36:],
                        host_object()[:-4], host_object()[:-4] + struct.pack("<I", 1),
                        host_object()[:36] + struct.pack("<I", 0) + host_object()[40:]):
                with self.subTest(member=obj), self.assertRaises(ValueError):
                    host.write_bytes(prefix + ar_member("later.o", obj))
                    with host.open("rb") as stream:
                        kit.check_host_objects(stream)

    def test_static_archive_must_export_the_mac_entry_point(self):
        with tempfile.TemporaryDirectory() as scratch:
            host = Path(scratch) / "libport_loader.a"
            host.write_bytes(b"wrong file")
            # The compiler-only archive never links or ships this member.
            kit.check_binaries({"bin/libport_loader.a": host}, compiler_only=True)
            with self.assertRaisesRegex(ValueError, "static port-loader archive"):
                kit.check_binaries({"bin/libport_loader.a": host})
            host.write_bytes(b"!<arch>\n" + ar_member("host.o", host_object()))
            entry = b"0000000000000134 T _port_static_runner_main\n"

            def check(lines, status=0):
                with patch.object(kit.subprocess, "run") as lipo, \
                        patch.object(kit.subprocess, "Popen") as nm:
                    process = nm.return_value.__enter__.return_value
                    process.stdout = iter(lines)
                    process.wait.return_value = process.returncode = status
                    kit.check_binaries({"bin/libport_loader.a": host})
                    lipo.assert_called_once_with(["/usr/bin/lipo", host, "-verify_arch", "arm64"],
                                                 check=True)
                    nm.assert_called_once_with(["/usr/bin/nm", "--no-llvm-bc", "-arch", "arm64", "-gU", "-B", host],
                                               stdout=subprocess.PIPE)

            check([b"lib(other.o):\n", b"0000000000000000 T _another_function\n", entry])
            for invalid in ([], [entry, entry], [entry.replace(b" T ", b" D ")],
                            [b"                 U _port_static_runner_main\n"],
                            [entry.replace(b"_main", b"_main_helper")]):
                with self.subTest(lines=invalid), self.assertRaisesRegex(ValueError, "arm64 definition"):
                    check(invalid)
            with self.assertRaises(subprocess.CalledProcessError):
                check([entry], 1)

    @unittest.skipUnless(sys.platform == "darwin", "requires the macOS link tools")
    def test_mac_link_input_with_real_archive_symbols(self):
        # Isolate the symbol check. These objects are never linked or run.
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            for name in ("port_static_runner_main", "port_static_runner_main_old"):
                source = f".text\n.globl _{name}\n_{name}:\n    ret\n"
                obj = root / f"{name}.o"
                archive = root / f"{name}.a"
                subprocess.run(["/usr/bin/clang", "-arch", "arm64", "-c", "-x", "assembler",
                                "-mmacosx-version-min=14.0", "-", "-o", obj],
                               input=source, text=True, check=True)
                subprocess.run(["/usr/bin/ar", "-rcs", archive, obj], check=True)
                if name == "port_static_runner_main":
                    kit.check_static_host(archive)
                else:
                    with self.assertRaisesRegex(ValueError, "arm64 definition"):
                        kit.check_static_host(archive)

    @unittest.skipUnless(sys.platform == "darwin", "requires the macOS link tools")
    def test_mac_entry_is_defined_in_the_native_symbol_table(self):
        # Give each object a valid but deliberately unrelated embedded
        # module. Only the definition that the arm64 linker can see counts.
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            entry = "port_static_runner_main"
            other = "another_entry"
            for native, embedded in ((entry, other), (other, entry)):
                with self.subTest(native=native):
                    source = f"int {embedded}(void) {{ return 0; }}\n"
                    subprocess.run(
                        ["/usr/bin/clang", "-arch", "arm64", "-x", "c", "-emit-llvm",
                         "-c", "-", "-o", "info.bc"],
                        input=source, text=True, cwd=root, check=True)
                    asm = (f".text\n.globl _{native}\n_{native}:\n    ret\n"
                           '.section __LLVM,__bitcode,regular\n.incbin "info.bc"\n')
                    obj = root / f"{native}.o"
                    archive = root / f"{native}.a"
                    subprocess.run(
                        ["/usr/bin/clang", "-arch", "arm64", "-c", "-x", "assembler",
                         "-mmacosx-version-min=14.0", "-", "-o", obj],
                        input=asm, text=True, cwd=root, check=True)
                    subprocess.run(["/usr/bin/ar", "-rcs", archive, obj], check=True)
                    if native == entry:
                        kit.check_static_host(archive)
                    else:
                        with self.assertRaisesRegex(ValueError, "arm64 definition"):
                            kit.check_static_host(archive)

    def test_symbolic_links_are_refused_in_each_component(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            (root / "files").mkdir()
            (root / "files/ok").write_text("ok")
            (root / "file").symlink_to("files/ok")
            (root / "dir").symlink_to("files", target_is_directory=True)
            self.assertEqual(kit.regular(root, "files/ok"), root / "files/ok")
            for f in ["file", "dir/ok"]:
                with self.assertRaisesRegex(ValueError, "symlink"):
                    kit.regular(root, f)

    def test_streaming_archive_is_stable_and_rejects_modified_files(self):
        # Non-executable test input exercises serialization only.
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            source = root / "note"
            source.write_bytes(b"example")
            data = {"README.md": source}
            h = hashlib.sha256(source.read_bytes()).hexdigest()
            sums = f"{h}  README.md\n".encode("ascii")
            expected = {"README.md": h, "SHA256SUMS": hashlib.sha256(sums).hexdigest()}
            a, b = root / "a", root / "b"
            kit.write_archive(a, "kit", data, sums)
            os.utime(source, (1, 1))
            source.chmod(0o600)
            kit.write_archive(b, "kit", data, sums)
            self.assertEqual(a.read_bytes(), b.read_bytes())
            kit.verify_archive(a, "kit", expected)
            source.write_bytes(b"changed while packaging")
            changed = root / "changed"
            kit.write_archive(changed, "kit", data, sums)
            with self.assertRaisesRegex(ValueError, "archive hash mismatch"):
                kit.verify_archive(changed, "kit", expected)
            damaged = bytearray(b.read_bytes())
            damaged[-8] ^= 1  # Bad CRC with an otherwise intact tar payload.
            b.write_bytes(damaged)
            with self.assertRaises(gzip.BadGzipFile):
                kit.verify_archive(b, "kit", expected)
            for bad in [
                dict(expected, extra=h), {"SHA256SUMS": expected["SHA256SUMS"]},
                {**expected, "README.md": "1" * 64},
            ]:
                with self.assertRaises(ValueError):
                    kit.verify_archive(a, "kit", bad)

    def test_offline_subset_rewrites_pins_and_excludes_playback(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            names = {f"bin/{name}" for name in kit.FULL_KIT | kit.DRIVERS} | set(kit.SUPPORT)
            names.update(("README.md", "scripts/shader_compiler_readme.md"))
            files = {name: root / name for name in names}
            for name, file in files.items():
                file.parent.mkdir(exist_ok=True, parents=True)
                file.write_text(name)
            hashes = {k: hashlib.sha256(p.read_bytes()).hexdigest() for k, p in files.items()}
            data, pins = kit.compiler_payload(files, hashes, root, root)
            self.assertEqual(set(data), set(pins))
            expected = {
                "port-factory", "native-coverage", "standalone-coverage",
                "vulkan-program", "vulkan-coverage", "shader_inputs",
            }
            actual = {k[4:] for k in data if k.startswith("bin/")}
            self.assertEqual(actual, expected | {"SHA256SUMS"})
            inner = data["bin/SHA256SUMS"].read_bytes()
            self.assertEqual(inner, kit.sums_bytes({k: hashes[f"bin/{k}"] for k in expected}))
            self.assertEqual(data["README.md"], files["scripts/shader_compiler_readme.md"])
            self.assertIn("scripts/compare_dispatches.py", data)
            self.assertIn("scripts/locate_dispatch.py", data)
            self.assertIn("docs/SHADER_READINESS.md", data)
            self.assertIn("scripts/check_dispatches.py", data)
            self.assertNotIn("scripts/check_precompiled_app.sh", data)
            self.assertNotIn("scripts/repeat_dispatches.py", data)
            self.assertNotIn("scripts/check_recipe_trace.py", data)
            self.assertNotIn("crates/port-loader/tests/d3d12/triangle_compute.c", data)
            for name, file in data.items():
                self.assertEqual(pins[name], hashlib.sha256(file.read_bytes()).hexdigest())
            with self.assertRaises(ValueError):
                kit.inventory(inner.decode("ascii"))

            sums = kit.sums_bytes(pins)
            archive = root / "compiler.tar.gz"
            kit.write_archive(archive, "compiler", data, sums)
            expected = {**pins, "SHA256SUMS": hashlib.sha256(sums).hexdigest()}
            kit.verify_archive(archive, "compiler", expected)
            # A full kit index from the same build must not verify as a compiler index.
            expected["bin/SHA256SUMS"] = hashlib.sha256(manifest(kit.FULL_KIT).encode()).hexdigest()
            with self.assertRaises(ValueError):
                kit.verify_archive(archive, "compiler", expected)

    def test_offline_scripts_can_import_from_the_compiler_payload(self):
        with tempfile.TemporaryDirectory() as d:
            scratch = Path(d)
            # Only support files are exercised here. Executables are checked on a build Mac.
            files = {name: kit.ROOT / name for name in kit.SUPPORT}
            files.update({f"bin/{name}": None for name in kit.FULL_KIT})
            selected, _ = kit.compiler_payload(files, dict.fromkeys(files, "a" * 64), scratch)
            scripts = scratch / "scripts"
            scripts.mkdir()
            for name, file in selected.items():
                if name.startswith("scripts/") and name.endswith(".py"):
                    (scratch / name).write_bytes(file.read_bytes())
            for file in scripts.glob("*.py"):
                with self.subTest(name=file.name):
                    subprocess.run([sys.executable, "-B", "-E", "-s", file, "--help"],
                                   cwd=scratch, stdout=subprocess.DEVNULL, check=True, timeout=30)

    def test_full_kit_replay_checks_work_without_the_checkout(self):
        with tempfile.TemporaryDirectory() as d:
            scripts = Path(d) / "scripts"
            scripts.mkdir()
            for name in kit.SUPPORT:
                if name.startswith("scripts/") and name.endswith(".py"):
                    (Path(d) / name).write_bytes((kit.ROOT / name).read_bytes())
            for tool, option in (("repeat_dispatches", b"--validated-runs"),
                                 ("check_recipe_trace", b"--pipeline-keys")):
                with self.subTest(tool=tool):
                    result = subprocess.run(
                        [sys.executable, "-B", "-E", "-s", f"scripts/{tool}.py", "--help"],
                        cwd=d, stdout=subprocess.PIPE, check=True, timeout=30,
                    )
                    self.assertIn(option, result.stdout)

    def test_existing_output_is_untouched(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            with self.assertRaisesRegex(ValueError, "new output"):
                kit.package(root / "absent", root)
            self.assertFalse(list(root.iterdir()))


if __name__ == "__main__":
    unittest.main()
