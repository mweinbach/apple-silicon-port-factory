"""Host checks for portable shader kit inventories and archive integrity."""

import gzip
import hashlib
import os
from pathlib import Path
import tempfile
import unittest

import package_shader_kit as kit


def manifest(names):
    return "".join(f"{'0' * 64}  {name}\n" for name in sorted(names))


class ShaderKitPackage(unittest.TestCase):
    def test_closed_inventory(self):
        for valid in (kit.TOOLS, kit.TOOLS | kit.DRIVERS):
            self.assertEqual(set(kit.inventory(manifest(valid))), valid)
        for names in (
            kit.TOOLS - {"shader_inputs"},
            kit.TOOLS | {"moltenvk/sealed/libMoltenVK.dylib"},
            (kit.TOOLS | kit.DRIVERS) - {"moltenvk/capture/MoltenVK-notices.txt"},
            kit.TOOLS | {"../extra"},
            kit.TOOLS | {"/outside"},
            kit.TOOLS | {"PORT-FACTORY"},
        ):
            with self.subTest(names=names), self.assertRaises(ValueError):
                kit.inventory(manifest(names))
        with self.assertRaisesRegex(ValueError, "duplicate"):
            kit.inventory(manifest(kit.TOOLS) + manifest({"port-runner"}))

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

    def test_existing_output_is_untouched(self):
        with tempfile.TemporaryDirectory() as d:
            root = Path(d)
            with self.assertRaisesRegex(ValueError, "new output"):
                kit.package(root / "absent", root)
            self.assertFalse(list(root.iterdir()))


if __name__ == "__main__":
    unittest.main()
