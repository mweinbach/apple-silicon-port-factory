"""Offline checks for Wine exception payloads and exact DLL forwards."""

import io
import unittest

if __package__:
    from . import wine_bindings as catalog
    from .wine_exports import parse_line
else:
    import wine_bindings as catalog
    from wine_exports import parse_line


def table(*specs):
    public = {}
    for module, line in specs:
        entry = parse_line(line)
        assert entry and entry.visibility == "public"
        public[module, entry.name or f"#{entry.ordinal}"] = entry
    return public


def render(public, providers=(), gaps=None):
    output = list(catalog.generate(public, public if gaps is None else gaps, providers))
    assert output[0] == catalog.OUTPUT
    return output[1:]


class SupplementTests(unittest.TestCase):
    def test_stub_preserves_abi_unknown_names_and_ordinals(self):
        public = table(
            ("a.dll", "2 stub @"),
            ("a.dll", "3 stub -noname PrivateSpelling"),
            ("a.dll", "4 stub Registered"),
            ("b.dll", "@ stub ?mangle@@YA_HXZ"),
            ("win32u.dll", "@ stub -syscall NtUserUnsupported"),
            ("ntdll.dll", "@ stub -syscall=0x013e NtOld"),
        )
        self.assertEqual(render(public), [
            "a.dll\t#2\t2\tstub\t-",
            "a.dll\t#3\t3\tstub\tPrivateSpelling",
            "a.dll\tRegistered\t4\tstub\t=",
            "b.dll\t?mangle@@YA_HXZ\t-\tstub\t=",
            "ntdll.dll\tNtOld\t-\tsyscall\t=",
            "win32u.dll\tNtUserUnsupported\t-\tsyscall\t=",
        ])
        self.assertFalse(render(public, gaps=set()))
        self.assertFalse(render(public, providers=set(public)))

    def test_no_unknown_forward_or_function_becomes_a_stub(self):
        public = table(
            ("a.dll", "1 stdcall @() b.Fn"),
            ("a.dll", "@ cdecl Fn()"),
            ("a.dll", "@ extern Data"),
        )
        self.assertFalse(render(public, {("b.dll", "Fn")}))

    def test_versioned_and_anonymous_forwards_use_reviewed_provider_only(self):
        public = table(
            ("d3dx10_33.dll", "@ stdcall D3DX10GetDriverLevel(ptr) d3dx10_37.D3DX10GetDriverLevel"),
            ("d3dx10_36.dll", "@ stdcall D3DX10GetDriverLevel(ptr) d3dx10_38.D3DX10GetDriverLevel"),
            ("d3dx10_38.dll", "@ stdcall D3DX10GetDriverLevel(ptr) d3dx10_37.D3DX10GetDriverLevel"),
            ("sfc.dll", "2 stdcall @() sfc_os.Example"),
            ("sfc.dll", "3 stdcall Named() sfc_os.Named"),
        )
        self.assertEqual(render(public), [
            "d3dx10_33.dll\tD3DX10GetDriverLevel\t-\td3dx10_37.dll\t=",
            "sfc.dll\t#2\t2\tsfc_os.dll\tExample",
        ])
        with self.assertRaises(ValueError):
            render(table(("sfc.dll", "2 stdcall @() wrong.Other")))

    def test_catalog_provider_wins_without_widening_module(self):
        public = table(
            ("windows.storage.dll", "@ stub Retired"),
            ("netutils.dll", "7 stub Name"),
        )
        stream = io.StringIO(catalog.V1_HEADER + "\n"
                            "netapi32.dll\tName\t-\tM\tpartial\tr\ta.rs\n"
                            "netapi32.dll\tOther\t-\tM\treal\tr\ta.rs\n"
                            "windows_storage.dll\tRetired\t-\tM\treal\tr\tb.rs\n"
                            "netutils.dll\tName\t7\tM\tstub\tr\tdb/wine12_exports.tsv\n")
        providers = catalog.providers(stream)
        self.assertEqual(render(public, providers), ["netutils.dll\tName\t7\tnetapi32.dll\t="])
        self.assertFalse(render(public, providers | {("netutils.dll", "Name")}))
        with self.assertRaises(ValueError):
            catalog.providers(io.StringIO(catalog.V1_HEADER + "\na.dll\tName\t-\n"))

    def test_only_current_unambiguous_public_rows_can_regenerate(self):
        public = table(("a.dll", "3 stub @"), ("a.dll", "@ stub Example"))
        hidden = "a.dll\t-\t3\tstub\twine-stub\t#3\t3 stub @\n"
        named = "a.dll\tExample\t@\tstub\tunresolved-name\t-\t@ stub Example\n"

        def read(data):
            return catalog.read_gaps(io.StringIO(catalog.GAPS + "\n" + data), public)

        self.assertEqual(read(named + hidden), set(public))
        self.assertEqual(read(hidden.replace("wine-stub\t#3", "missing-ordinal\t-")),
                         {("a.dll", "#3")})
        for bad in (
            hidden + hidden, hidden.replace("#3", "Other"), hidden.replace("\t-\t", "\t#3\t"),
            hidden.replace("wine-stub", "bound-ordinal-mismatch"),
            named.replace("@ stub", "@ stdcall"), named.replace("\t@\t", "\t1\t"),
            named.replace("unresolved-name", "missing-ordinal"), named.rstrip() + "\textra",
            named.replace("a.dll", "private.dll"),
        ):
            with self.subTest(row=bad), self.assertRaises(ValueError):
                read(bad)


if __name__ == "__main__":
    unittest.main()
