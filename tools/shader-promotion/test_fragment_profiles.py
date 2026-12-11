import contextlib
import io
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
