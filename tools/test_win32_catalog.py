"""Portable negative tests for the Win32 registry comparison and catalog migration."""

from pathlib import Path
import tempfile
import contextlib
import io
import unittest

if __package__:
    from . import win32_catalog as surface, wine_exports, wine_bindings, workspace
else:
    import win32_catalog as surface
    import wine_exports
    import wine_bindings
    import workspace


class CatalogTest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        log = contextlib.redirect_stdout(io.StringIO())
        log.__enter__()
        self.addCleanup(log.__exit__, None, None, None)
        self.root = Path(temp.name)
        (self.root / "db").mkdir()
        self.file = self.root / surface.CATALOG
        self.keys = self.root / "registry.tsv"
        self.lines = [
            "test.dll\t#3\t3\tbuiltin\treal",
            "test.dll\tA\t10\tbuiltin\treal",
            "test.dll\tA\t11\tbuiltin\treal",
            "test.dll\tB\t-\tbuiltin\tpartial",
            "test.dll\tC\t-\twine12\tstub",
            "test.dll\tNoProvider\t-\tbuiltin\tfailing",
        ]
        self.live = [
            "#3\tfunction",
            "#10\tfunction",
            "#11\tfunction",
            "A\tfunction",
            "B\tdata",
            "C\twine-stub",
            "Private\tforward",
        ]
        self.save()
        self.snapshot()

    def save(self, lines=None):
        self.file.write_text(
            surface.HEADER
            + "\n"
            + "\n".join(self.lines if lines is None else lines)
            + "\n"
        )

    def snapshot(self, keys=None):
        raw = ["dll\tkey\troute"]
        raw.extend("test.dll\t" + k for k in (self.live if keys is None else keys))
        self.keys.write_text("\n".join(raw) + "\n")

    def test_named_alias_and_reviewed_exception_counts(self):
        entries = surface.load(self.root)
        _, counts, expected, gaps = surface.compare(entries, self.keys)
        self.assertEqual(counts["test.dll"], 6)
        self.assertEqual(gaps, [("test.dll", "NoProvider")])
        self.assertEqual(
            expected["test.dll"], {"#3", "#10", "#11", "A", "B", "C", "NoProvider"}
        )

    def test_bad_schema_duplicate_ordinal_and_extra_fields(self):
        for bad in (
            "test.dll\tD\t11\tbuiltin\treal",
            "test.dll\t#4\t7\tbuiltin\treal",
            "test.dll\t#4\t-\tbuiltin\treal",
            "test.dll\tD\t0\tbuiltin\treal",
            "test.dll\tD\t-\tunknown\treal",
            "test.dll\tD\t-\tbuiltin\tunknown",
            "test.dll\tD\t-\tbuiltin\treal\tx",
            "test.dll\tA\t10\tbuiltin\treal",
        ):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                self.save(sorted(self.lines + [bad]))
                surface.load(self.root)

    def test_lost_key_changed_route_and_duplicate_binding(self):
        items = surface.load(self.root)
        for variant in (
            self.live[1:],
            self.live[:-2],
            self.live + ["A\tdata"],
            [r.replace("C\twine-stub", "C\tfunction") for r in self.live],
            [r.replace("B\tdata", "B\twine-stub") for r in self.live],
        ):
            with self.subTest(variant=variant), self.assertRaises(ValueError):
                self.snapshot(variant)
                surface.compare(items, self.keys)

    def test_same_size_fake_symbol_and_extra_live_key_detected(self):
        (self.root / surface.WINE).write_text(
            "module\tsymbol\tordinal\troute\ttarget\ntest.dll\tC\t-\tstub\t=\n"
        )
        receipt = self.root / surface.RECEIPT
        receipt.write_text(
            "catalog_fnv1a64\t0\n"
            + surface.SUMMARY
            + "\ntest.dll\tCORE_OS\t6\t7\t1\t"
            + "0" * 64
            + "\n"
        )
        report = self.root / "diff.tsv"
        surface.validate(self.root, self.keys, True, report)
        self.assertEqual(
            report.read_text().splitlines()[1:],
            ["test.dll\tPrivate\tforward\textra", "test.dll\tNoProvider\tmissing\tfailing"],
        )
        with self.assertRaises(FileExistsError):
            surface.validate(self.root, self.keys, report=report)
        self.snapshot(reversed(self.live))
        surface.validate(self.root, self.keys)
        self.snapshot(self.live + ["Unexpected\tfunction"])
        with self.assertRaisesRegex(ValueError, "registry drift"):
            surface.validate(self.root, self.keys)
        self.snapshot()
        self.save([line.replace("B\t-", "BadSymbol\t-") for line in self.lines])
        with self.assertRaisesRegex(ValueError, "review"):
            surface.validate(self.root)
        with self.assertRaisesRegex(ValueError, "BadSymbol"):
            surface.validate(self.root, self.keys, True)

    def test_compat_exports_preserve_provider_identity_and_aliases(self):
        history = self.root / "v1.tsv"
        old = [surface.V1]
        for row in self.lines:
            d, s, n, provider, k = row.split("\t")
            src = surface.WINE if provider == "wine12" else "historical"
            old.append("\t".join((d, s, n, "CORE_OS", k, "origin", src)))
        history.write_text("\n".join(old) + "\n")
        receipt = self.root / surface.RECEIPT
        receipt.write_text(
            "catalog_fnv1a64\t0\n"
            + surface.SUMMARY
            + "\ntest.dll\tCORE_OS\t6\t7\t1\t"
            + "0" * 64
            + "\n"
        )
        compat = self.root / "compat.tsv"
        surface.expand(self.root, compat, history)
        self.assertEqual(history.read_bytes(), compat.read_bytes())
        self.assertEqual(
            wine_exports.read_catalog(self.file), wine_exports.read_catalog(compat)
        )
        with self.file.open() as compact, compat.open() as expanded:
            self.assertEqual(
                wine_bindings.providers(compact), wine_bindings.providers(expanded)
            )


class WorkspaceTest(unittest.TestCase):
    def test_reverse_edges_round_trip_and_domain_ownership(self):
        g = workspace.graph(workspace.ROOT)
        for key, package in g.items():
            for dep in package["depends"]:
                self.assertIn(key, g[dep]["consumers"])
        self.assertIn("port-runner", {k["name"] for k in g.values()})
        self.assertTrue(
            any(v["name"].startswith("win32-shard-") and v["shard"] for v in g.values())
        )
        raw = workspace.explorer(g)
        self.assertNotIn("/*WORKSPACE*/", raw)
        self.assertIn("blood/packages/port-runner", raw)
        self.assertNotIn("<script src=", raw)
        self.assertEqual(raw.count("</script>"), 1)


if __name__ == "__main__":
    unittest.main()
