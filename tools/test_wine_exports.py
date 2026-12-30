"""Offline fixtures for wine_exports.py. No Wine installation or Git repository required."""

from contextlib import redirect_stderr, redirect_stdout
import csv
import io
from pathlib import Path
from subprocess import CompletedProcess
import tempfile
import unittest
from unittest.mock import patch

if __package__:
    from . import wine_exports as audit
else:
    import wine_exports as audit


class SpecTests(unittest.TestCase):
    def test_x64_filters_and_decorated_names(self):
        spec = """
        ; architecture variants
        @ thiscall -arch=i386 Method(ptr)
        @ stdcall -arch=win32 Method(ptr)
        @ cdecl -arch=arm64,arm64ec Method(ptr)
        @ cdecl -arch=win64 Method(ptr)
        @ stdcall -i386 Legacy()
        @ stub -arch=!x86_64 Other
        @ cdecl -arch=arm,x86_64 ??_Thing@@YAXXZ()
        @ cdecl -arch=!i386,!arm64ec Shared()
        @ stdcall -arch=amd64 -syscall=0x000a NtCall(long)
        apiset api-ms-win-example-l1-1-0 = demo.dll
        """
        self.assertEqual(list(audit.parse_spec(spec, "sample")),
                         ["Method", "??_Thing@@YAXXZ", "Shared", "NtCall"])

    def test_kinds_and_comments(self):
        spec = """
        @ stub Missing(ptr) # a stub can have arguments
        @ stdcall -import Imported() Internal
        @ stdcall Alias(long) Handler
        @ stdcall Forward() another.#123 ; keep embedded hash
        @ extern Data local_data
        @ extern Other another.data
        """
        result = audit.parse_spec(spec, "sample")
        self.assertEqual([e.kind for e in result.values()],
                         ["stub", "import", "local-alias", "forwarder", "data", "data-forwarder"])
        self.assertEqual(result["Forward"].spec, "@ stdcall Forward() another.#123")

    def test_rejects_ambiguous_or_unsupported_input(self):
        for line in ("@ mystery Thing", "@ stdcall -arch=future Thing()", "0 stub Bad",
                     "65536 stub Bad", "@ stub -noname Thing", "@ stdcall NoArgs",
                     "5 stub One\n5 stub Two", "@ stub Same\n@ stdcall Same()"):
            with self.subTest(line=line), self.assertRaisesRegex(ValueError, "sample:[12]:"):
                audit.parse_spec(line, "sample")


class CliTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        root = Path(temp.name)
        self.spec = root / "dlls/demo/demo.spec"
        self.spec.parent.mkdir(parents=True)
        self.catalog = root / "win32_apis.tsv"
        self.args = ["--wine", str(root), "--catalog", str(self.catalog)]
        self.catalog.write_text(audit.V1_HEADER + "\n")

    def bindings(self, *entries):
        with self.catalog.open("a") as stream:
            for dll, name, ordinal, kind in entries:
                print(dll, name, ordinal, "CAT", kind, "path", "src", sep="\t", file=stream)

    def report(self, *args):
        out = io.StringIO()
        with redirect_stdout(out):
            audit.main(self.args + ["Demo.DLL", "demo", *args])
        return list(csv.DictReader(io.StringIO(out.getvalue()), delimiter="\t"))

    def add_module(self, name, archs, source):
        directory = self.spec.parent.parent / name
        directory.mkdir(exist_ok=True)
        (directory / "Makefile.in").write_text(
            f"MODULE = {name}.dll\n" + (f"ENABLE_ARCHS = {archs}\n" if archs else "")
        )
        if source is not None:
            (directory / f"{name}.spec").write_text(source)

    def test_discovery_includes_unbound_x64_specs_and_conditional_cpp(self):
        self.add_module("demo", "x86_64 arm64ec", "@ stdcall Named()\n")
        self.add_module("extra", "$(CXX_PE_ARCHS)", "12 stdcall Other()\n")
        self.add_module("resource", "", None)
        for name, archs in [("old", "i386"), ("old16", "$(WIN16_ARCH)"), ("ec", "arm64ec")]:
            self.add_module(name, archs, "@ stub WrongArchitecture\n")
        self.bindings(("demo.dll", "Named", "-", "real"))
        out = io.StringIO()
        with redirect_stdout(out):
            audit.main(self.args + ["--all-dlls"])
        rows = csv.DictReader(io.StringIO(out.getvalue()), delimiter="\t")
        self.assertEqual([(r["dll"], r["symbol"], r["catalog_kind"]) for r in rows],
                         [("demo.dll", "Named", "real"), ("extra.dll", "Other", "missing")])
        self.add_module("unknown", "$(NEW_ARCH)", "@ stub NewArch\n")
        with self.assertRaisesRegex(ValueError, "unsupported ENABLE_ARCHS"):
            audit.discover_dlls(self.spec.parents[2])

    def test_ordinal_limits_preserve_private_and_unnamed_slots(self):
        self.add_module("demo", "", "2 stdcall Name()\n50 stub -private @\n51 stub -i386 WrongArch\n")
        self.add_module("anon", "x86_64", "8 stdcall -noname Alias(long)\n")
        self.add_module("auto", "", "@ stub Dynamic\n")
        out = io.StringIO()
        with redirect_stdout(out):
            audit.main(self.args + ["--ordinal-limits"])
        entries = [line.strip() for line in out.getvalue().splitlines() if line.strip().startswith("OrdinalLimit {")]
        self.assertEqual(entries, ['OrdinalLimit { dll: "anon.dll", max_ordinal: 8 },',
                                   'OrdinalLimit { dll: "demo.dll", max_ordinal: 50 },'])
        explicit = io.StringIO()
        with redirect_stdout(explicit):
            audit.main(self.args + ["--ordinal-limits", "--format", "blood"])
        self.assertEqual(out.getvalue(), explicit.getvalue())

    def test_discovery_rejects_implicit_or_misleading_scope(self):
        self.add_module("demo", "", "2 stdcall Name()\n")
        with redirect_stderr(io.StringIO()):
            for opts in [["--ordinal-limits", "--format", "rust"], ["--all-dlls", "demo"], ["--all-dlls", "--since", "old"],
                         ["--ordinal-limits", "--summary"], ["--ordinal-limits", "--all-dlls"]]:
                with self.subTest(opts=opts), self.assertRaises(SystemExit):
                    audit.main(self.args + opts)
        (self.spec.parent / "Makefile.in").write_text("MODULE = different.dll\n")
        with self.assertRaisesRegex(ValueError, "unexpected spec"):
            audit.discover_dlls(self.spec.parents[2])

    def test_exact_name_no_dll_or_target_fallback(self):
        self.spec.write_text("@ stdcall Name() Target\n@ stdcall Other() away.Other\n@ stub Stub\n")
        self.bindings(("DEMO.dll", "name", "-", "real"), ("demo.dll", "Target", "-", "real"),
                      ("away.dll", "Other", "-", "real"), ("demo.dll", "Stub", 8, "partial"))
        rows = self.report()
        self.assertEqual([r["catalog_kind"] for r in rows], ["missing", "missing", "partial"])
        self.assertEqual((rows[2]["wine_kind"], rows[2]["ordinal_status"]), ("stub", "auto"))

    def test_fixed_ordinals_private_noname_and_conflicts(self):
        self.spec.write_text("""
        1 stdcall -private -ordinal Named()
        2 stdcall -noname Hidden()
        3 stub @
        4 stdcall Moved()
        5 stdcall Occupant()
        6 stdcall Missing()
        7 stdcall Ambiguous()
        """)
        self.bindings(("demo.dll", "Named", 10, "real"), ("demo.dll", "Named", 1, "real"),
                      ("demo.dll", "Hidden", 9, "real"), ("demo.dll", "Internal", 2, "failing"),
                      ("demo.dll", "Moved", 8, "partial"), ("demo.dll", "Wrong", 5, "stub"),
                      ("demo.dll", "Ambiguous", 7, "real"), ("demo.dll", "Also", 7, "stub"))
        rows = self.report()
        self.assertEqual([r["ordinal_status"] for r in rows],
                         ["match", "occupied", "missing", "conflict", "conflict", "missing", "conflict"])
        self.assertEqual((rows[0]["visibility"], rows[0]["named_ordinals"]), ("private", "1,10"))
        self.assertEqual((rows[1]["symbol"], rows[1]["catalog_kind"]), ("-", "failing"))
        self.assertEqual((rows[4]["catalog_kind"], rows[4]["slot"]), ("missing", "Wrong=stub"))
        self.assertEqual(rows[6]["slot"], "Also=stub,Ambiguous=real")

    @patch.object(audit.subprocess, "run")
    def test_delta_uses_local_tag_and_tracks_declaration_changes(self, run):
        old = "@ stub A\n2 stdcall B(ptr)\n@ stub C\n@ cdecl D (long) # old\n@ stub -i386 X"
        run.return_value = CompletedProcess([], 0, old, "")
        self.spec.write_text("@ stdcall A()\n3 stdcall B(ptr)\n@ cdecl D(long)\n@ extern E\n")
        rows = self.report("--since", "wine-11.23")
        self.assertEqual([(r["symbol"], r["change"]) for r in rows],
                         [("A", "changed"), ("B", "changed"), ("E", "added"), ("C", "removed")])
        self.assertEqual((rows[0]["previous_kind"], rows[0]["wine_kind"]), ("stub", "function"))
        self.assertEqual(run.call_args.args[0][-1], "refs/tags/wine-11.23:dlls/demo/demo.spec")
        self.assertEqual(run.call_args.kwargs["env"]["GIT_ALLOW_PROTOCOL"], "")

    def test_windows_odbc_spelling_is_reported_separately_and_only_for_one_real_slot(self):
        self.add_module("odbc32", "", "86 stub ODBSetTryWaitValue\n")
        self.bindings(("odbc32.dll", "ODBCSetTryWaitValue", 86, "real"))
        out, err = io.StringIO(), io.StringIO()
        with redirect_stdout(out), redirect_stderr(err):
            audit.main(self.args + ["--check-bound-ordinals"])
        self.assertIn("0 matching fixed ordinals", out.getvalue())
        self.assertIn("1 documented spelling differences", out.getvalue())
        self.assertIn("Wine stub ODBSetTryWaitValue is unbound", err.getvalue())
        owner = ("odbc32.dll", "ODBCSetTryWaitValue", 86, "real")
        self.bindings(owner, ("odbc32.dll", "ODBSetTryWaitValue", "-", "real"))
        err = io.StringIO()
        with redirect_stdout(io.StringIO()), redirect_stderr(err):
            audit.main(self.args + ["--check-bound-ordinals"])
        self.assertIn("Wine stub ODBSetTryWaitValue is an alias", err.getvalue())
        with redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
            for slot, kind in [(87, "real"), ("-", "stub"), ("-", "partial")]:
                self.bindings(owner, ("odbc32.dll", "ODBSetTryWaitValue", slot, kind))
                with self.assertRaises(SystemExit):
                    audit.main(self.args + ["--check-bound-ordinals"])
            self.bindings(("odbc32.dll", "Unexpected", 86, "real"))
            with self.assertRaises(SystemExit):
                audit.main(self.args + ["--check-bound-ordinals"])

    def test_bound_ordinal_check_uses_public_fixed_names_and_skips_absent_dlls(self):
        self.spec.write_text("""
            1 stdcall Bound()
            2 stdcall -private Internal()
            3 stdcall -noname Hidden()
            4 stdcall Unbound()
            @ stdcall Automatic()
        """)
        self.bindings(("demo.dll", "Bound", 1, "real"), ("other.dll", "Other", 7, "real"),
                      ("demo.dll", "Internal", "-", "real"), ("demo.dll", "Hidden", "-", "real"),
                      ("demo.dll", "Automatic", "-", "real"))
        output = io.StringIO()
        with redirect_stdout(output):
            audit.main(self.args + ["--check-bound-ordinals"])
        self.assertIn("1 DLLs checked, 1 without a literal spec, 1 matching fixed", output.getvalue())

    def test_missing_and_conflicting_slots_fail_with_actionable_diagnostics(self):
        self.spec.write_text("1 stub Bound\n2 stdcall Name()\n3 stdcall Other()")
        self.bindings(("demo.dll", "Bound", "-", "partial"), ("demo.dll", "Name", 99, "real"),
                      ("demo.dll", "Wrong", 3, "real"))
        errors = io.StringIO()
        with redirect_stderr(errors), self.assertRaises(SystemExit) as err:
            self.report("--check-bound-ordinals")
        self.assertEqual(err.exception.code, 1)
        self.assertIn("demo.dll!Bound #1: missing", errors.getvalue())
        self.assertIn("demo.dll!Name #2: conflict, named ordinals 99", errors.getvalue())
        self.assertIn("demo.dll!Other #3: conflict, named ordinals -, slot Wrong=real", errors.getvalue())

    def test_bound_ordinal_check_rejects_empty_or_unusable_input(self):
        for args in ([], ["--check-bound-ordinals"], ["--check-bound-ordinals", "unknown"],
                     ["--check-bound-ordinals", "--since", "wine-11.23"],
                     ["--check-bound-ordinals", "--summary"]):
            with self.subTest(args=args), redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as err:
                audit.main(self.args + args)
            self.assertEqual(err.exception.code, 2)

    def test_summary_separates_stubs_and_functions(self):
        self.spec.write_text("@ stub A\n@ stub B\n@ cdecl C()")
        rows = self.report("--summary")
        self.assertEqual({r["wine_kind"]: r["count"] for r in rows}, {"stub": "2", "function": "1"})

    @patch.object(audit.subprocess, "run")
    def test_missing_git_object_does_not_turn_into_additions(self, run):
        self.spec.write_text("@ stub A")
        run.return_value = CompletedProcess([], 128, "", "unknown tag")
        errors, output = io.StringIO(), io.StringIO()
        with redirect_stderr(errors), redirect_stdout(output), self.assertRaises(SystemExit):
            audit.main(self.args + ["demo", "--since", "wine-11.23"])
        self.assertIn("unknown tag", errors.getvalue())
        self.assertEqual(output.getvalue(), "")

    def test_rejects_other_module_types_and_invalid_catalog_rows(self):
        self.spec.write_text("@ stub A")
        manifest = self.spec.with_name("Makefile.in")
        manifest.write_text("MODULE = demo.dll16")
        with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            self.report()
        manifest.write_text("MODULE = demo.dll")
        self.bindings(("demo.dll", "A", 1, "unknown"))
        with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            self.report()

    def test_bad_catalog_bad_tag_or_missing_spec_is_an_error(self):
        self.spec.write_text("@ stub Name")
        for args in (["../other"], ["--since", "HEAD:other"], ["absent"], []):
            if not args:
                self.catalog.write_text("wrong\theader\n")
            with self.subTest(args=args), redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as err:
                self.report(*args)
            self.assertEqual(err.exception.code, 2)


if __name__ == "__main__":
    unittest.main()
