import contextlib
import hashlib
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import fragment_profiles as profiles


class FragmentProfiles(unittest.TestCase):
    def test_closed_profiles_from_checkout(self):
        guards, builder, mips = (
            profiles.features(name, profiles.CRATE)
            for name in ("shared-guards", "shared-builder", "paired-mips")
        )
        self.assertEqual([len(guards), len(builder), len(mips)], [22, 44, 45])
        self.assertLess(set(guards), set(builder))
        self.assertEqual(set(mips), {*builder, "experimental-mip-pairs"})
        for f in (guards, builder, mips):
            self.assertEqual(sorted(set(f)), f)
            self.assertNotIn("experimental-fragment-visibility", f)
            profiles.check_features(f, [*reversed(f), "metal"])
            profiles.check_features(f, ["tools", "default", "metal", *f])

    def test_checked_pairs_keep_the_ordinary_profile(self):
        for suffix in ("lines", "blends"):
            base = profiles.features("short-" + suffix, profiles.CRATE)
            pair = "checked-" + suffix
            checked = profiles.required(pair, profiles.CRATE, True)
            self.assertEqual(len(base), 53 + (suffix == "blends"))
            self.assertEqual(set(checked), {*base, "experimental-prepared-gradients"})
            self.assertNotIn("experimental-fragment-visibility", checked)
            self.assertEqual("experimental-line-blends" in checked, suffix == "blends")
            with self.assertRaisesRegex(ValueError, "requires a prepared"):
                profiles.required("short-" + suffix, profiles.CRATE, True)

    def test_checked_view_and_arithmetic_experiments(self):
        checked = set(profiles.features("checked-lines", profiles.CRATE))

        def selected(name, count):
            flags = profiles.required("checked-" + name, profiles.CRATE, True)
            self.assertEqual(count, len(flags))
            self.assertEqual(flags, sorted(set(flags)))
            self.assertLess(checked, set(flags))
            self.assertNotIn("experimental-fragment-visibility", flags)
            profiles.check_features(flags, ["metal", *flags])
            return set(flags)

        latch = selected("latch", 57)
        self.assertEqual(latch - checked, {"experimental-prepared-pages",
                                          "experimental-prepared-reads",
                                          "experimental-latch-copies"})
        sizes = latch | {"experimental-mip-extrema", "experimental-prepared-sizes",
                         "experimental-prepared-isotropic"}
        views = selected("views", 61)
        squares = selected("squares", 61)
        self.assertEqual(views, sizes | {"experimental-loop-defaults"})
        self.assertEqual(squares, sizes | {"experimental-prepared-squares"})
        # Equally many flags can certify different inputs and different code.
        with self.assertRaisesRegex(ValueError, "feature mismatch"):
            profiles.check_features(views, ["metal", *squares])
        blends = selected("square-blends", 63)
        self.assertEqual(blends, views | squares | {"experimental-line-blends"})
        self.assertEqual(selected("bounds", 64), blends | {"experimental-normal-bounds"})

    def test_checked_loop_fixture_and_replay_have_distinct_inputs(self):
        def checked(suffix):
            return set(profiles.required("checked-" + suffix, profiles.CRATE, True))

        base = checked("squares")
        extra = set()
        for name in ("single-lines", "cutouts", "loops"):
            extra.add("experimental-prepared-" + name)
            self.assertEqual(checked(name), base | extra)
        fixture = checked("loops")
        replay = checked("loop-blends")
        self.assertEqual(replay, checked("square-blends") | extra)
        self.assertEqual(replay - fixture, {
            "experimental-loop-defaults", "experimental-line-blends"})
        self.assertEqual(checked("loop-bounds"), replay | {"experimental-normal-bounds"})
        for need, built in ((fixture, replay), (replay, fixture),
                            (checked("bounds"), fixture),
                            (replay, checked("loop-bounds"))):
            with self.assertRaisesRegex(ValueError, "feature mismatch"):
                profiles.check_features(need, ["metal", *built])

    def test_checked_view_fixtures_use_the_exact_predecessor(self):
        row = profiles.required("checked-loops", profiles.CRATE, True)
        for profile, feature in (
                ("regions", "prepared-regions"),
                ("casts", "compact-ftou"),
                ("extrema", "line-extrema"),
                ("ranges", "prepared-ranges"),
                ("scales", "prepared-scales"),
                ("endpoints", "prepared-endpoints"),
                ("outputs", "output-vectors"),
                ("spans", "prepared-spans")):
            expected = sorted([*row, "experimental-" + feature])
            actual = profiles.required("checked-" + profile, profiles.CRATE, True)
            self.assertEqual(actual, expected)
            profiles.check_features(actual, [*row, "metal", "experimental-" + feature])
            for wrong in (row, [*actual, "experimental-line-blends"]):
                with self.assertRaisesRegex(ValueError, "feature mismatch"):
                    profiles.check_features(actual, ["metal", *wrong])
            row = actual
        self.assertEqual(len(row), 72)
        observed = ["experimental-observed-extrema", "experimental-positive-roots"]
        handles = [*observed, "experimental-prepared-handles", "experimental-prepared-inert"]
        planes = [*handles, "experimental-prepared-planes", "experimental-prepared-zeros",
                  "experimental-prepared-quarters"]
        ranks = [*planes, "experimental-prepared-prefixes", "experimental-prepared-priority",
                 "experimental-prepared-offsets"]
        slim = sorted([*row, "experimental-prepared-channels"])
        filtered = sorted([*slim, "experimental-loop-defaults", "experimental-line-blends"])
        blends = sorted([*row, "experimental-loop-defaults", "experimental-line-blends"])
        for profile, expected in [
            ("checked-ranks", sorted([*slim, *ranks])),
            ("checked-rank-blends", sorted([*filtered, *ranks])),
            ("checked-rank-bounds", sorted([*filtered, *ranks, "experimental-normal-bounds"])),
            ("checked-planes", sorted([*slim, *planes])),
            ("checked-plane-blends", sorted([*filtered, *planes])),
            ("checked-plane-bounds", sorted([*filtered, *planes, "experimental-normal-bounds"])),
            ("checked-span-plane-bounds", sorted([*blends, *planes, "experimental-normal-bounds"])),
            ("checked-handles", sorted([*slim, *handles])),
            ("checked-handle-blends", sorted([*filtered, *handles])),
            ("checked-handle-bounds", sorted([*filtered, *handles, "experimental-normal-bounds"])),
            ("checked-span-handle-bounds", sorted([*blends, *handles, "experimental-normal-bounds"])),
            ("checked-floats", sorted([*slim, *observed])),
            ("checked-float-blends", sorted([*filtered, *observed])),
            ("checked-float-bounds", sorted([*filtered, *observed, "experimental-normal-bounds"])),
            ("checked-span-floats", sorted([*blends, *observed])),
            ("checked-span-float-bounds", sorted([*blends, *observed, "experimental-normal-bounds"])),
            ("checked-channels", slim),
            ("checked-channel-blends", filtered),
            ("checked-channel-bounds", sorted([*filtered, "experimental-normal-bounds"])),
            ("checked-span-blends", blends),
            ("checked-span-bounds", sorted([*blends, "experimental-normal-bounds"])),
        ]:
            self.assertEqual(profiles.required(profile, profiles.CRATE, True), expected)
            with self.assertRaises(ValueError):
                profiles.check_features(expected, row)

    def test_mesh_feature_is_independent_of_compiler_features(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder).resolve()
            crate = root / "dxil-metal"
            transcript = root / "events"
            expected = ["experimental-prepared-gradients"]
            target = dict(name="d3d12_metal", kind=["lib"],
                          src_path=str(root / "d3d12-metal/src/lib.rs"))
            log = dict(reason="compiler-artifact", target=target, features=expected)

            def check(*rows):
                data = b"".join(json.dumps(r).encode() + b"\n" for r in rows)
                transcript.write_bytes(data)
                return profiles.check_mesh(crate, transcript, hashlib.sha256(data).hexdigest())

            self.assertEqual(check(log), expected)
            with self.assertRaisesRegex(ValueError, "transcript changed"):
                profiles.check_mesh(crate, transcript, "0" * 64)
            for invalid in ((), (log, log), (dict(log, features=[]),),
                            (dict(log, features=[*expected, "experimental-indexed-payloads"]),),
                            (dict(log, target=dict(target, kind=["test"])),),
                            (dict(log, target=dict(target, src_path="other/src/lib.rs")),)):
                with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                    check(*invalid)

    def test_implied_feature_drift(self):
        with tempfile.TemporaryDirectory() as tmp:
            name = "experimental-mip-pairs"
            root = Path(tmp)
            manifest = root / "Cargo.toml"
            features = profiles.features("paired-mips", profiles.CRATE)
            text = "[features]\n" + "".join(f"{x} = []\n" for x in features if x != name)
            manifest.write_text(text)
            with self.assertRaisesRegex(ValueError, "missing feature"):
                profiles.features("paired-mips", root)
            manifest.write_text(text + f'{name} = ["extra"]\nextra = []\n')
            with self.assertRaisesRegex(ValueError, "unexpectedly enables"):
                profiles.features("paired-mips", root)

    def test_nearby_builds_and_other_features_are_distinct(self):
        f = profiles.features("paired-mips", profiles.CRATE)
        good = ["metal", *f]
        for changed in (f, [*good, "metal"], good[:-1],
                        [*good, "experimental-fragment-visibility"], [*good, "unclassified"],
                        ["metal", *profiles.features("shared-builder", profiles.CRATE)]):
            with self.subTest(changed=changed), self.assertRaises(ValueError):
                profiles.check_features(f, changed)

    def test_uses_the_verified_feature_list(self):
        f = profiles.features("shared-builder", profiles.CRATE)
        with patch.object(profiles.compiler_build, "verify") as verify:
            a, b = Path("build.json"), Path("bindings")
            verify.return_value = {"features": ["metal", *f], "compiler": "a" * 32}
            row = profiles.verify("shared-builder", profiles.CRATE, a, b)
            verify.assert_called_once_with(a, b, profiles.CRATE)
            self.assertEqual(row["compiler"], "a" * 32)
            self.assertEqual(row["fragment_profile"], "shared-builder")
            with self.assertRaisesRegex(ValueError, "missing .*experimental-mip-pairs"):
                profiles.verify("paired-mips", profiles.CRATE, a, b)
            verify.side_effect = ValueError("stale compiler")
            with self.assertRaisesRegex(ValueError, "stale compiler"):
                profiles.verify("shared-builder", profiles.CRATE, a, b)

    def test_cli_outputs_exact_names(self):
        stream = io.StringIO()
        with patch("sys.argv", ["fragment_profiles.py", "paired-mips"]):
            with contextlib.redirect_stdout(stream):
                profiles.main()
        expected = ["dxil-metal/" + x for x in profiles.features("paired-mips", profiles.CRATE)]
        self.assertEqual(stream.getvalue(), ",".join(expected) + "\n")


if __name__ == "__main__":
    unittest.main()
