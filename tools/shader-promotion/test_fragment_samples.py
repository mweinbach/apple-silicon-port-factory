import hashlib
import json
from pathlib import Path
import tempfile
import unittest

import fragment_samples as reader


class Replay(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.pins = {}
        self.tag = "draw-31-0"
        self.recipe = "b" * 32
        self.order = ["signed", "checked", "checked", "signed"]
        self.plan = {"version": 1, "recipes": {"0": self.recipe},
                     "draws": {self.tag: {"order": list(self.order), "save": True}}}
        # One change to a signed zero, one whole word and one NaN payload.
        self.base = b"\0" * 65536 + bytes.fromhex("0100c07f")
        self.actual = bytes.fromhex("00000080") + b"\0" * 65528 + bytes.fromhex("ffffffff0200c07f")
        before, color = self.image(self.base), self.image(self.actual)
        planes = []
        for slot, key, count in [(0, color, 3), (1, before, 0)]:
            outputs = [dict(sha=key, changed=count, differences=0) for _ in self.order]
            planes.append(dict(slot=slot, preimage=before, original=key,
                               writtenDiff=count, outputs=outputs))
        self.draw = dict(device="test", registry=99, frame=31, ordinal=0, recipe=self.recipe,
                         sequence=list(self.order), gpuSuccess=True, argumentsEqual=True,
                         renders=[dict(name=label) for label in self.order],
                         attachments=[dict(slot=i, width=16385, height=1) for i in range(2)],
                         planes=planes)
        self.summary = dict(changed=[3, 0], order=list(self.order),
                            differences=[[0, 0] for _ in self.order])
        self.receipt = dict(exit=0, complete=True, control_match=True, observations=self.pins,
                            draws={self.tag: self.summary})

    def image(self, data):
        key = hashlib.sha256(data).hexdigest()
        name = key + ".samples"
        (self.root / name).write_bytes(data)
        self.pins[name] = key
        return key

    def save(self, name, data):
        blob = json.dumps(data).encode()
        (self.root / name).write_bytes(blob)
        return hashlib.sha256(blob).hexdigest()

    def read(self, expected=None, slots=2):
        self.pins["replay.json"] = self.save("replay.json", self.plan)
        file = self.tag + ".json"
        self.pins[file] = self.save(file, self.draw)
        digest = self.save("receipt.json", self.receipt)
        return reader.verify(self.root, self.root / "receipt.json", expected or digest, slots)

    def test_repeats_and_exact_words_across_chunks(self):
        result = self.read()
        self.assertEqual(result["distinct_images"], 2)
        self.assertEqual(result["draws"][self.tag],
                         dict(changed=[3, 0], recipe=self.recipe, renders=4))

    def test_one_bit_in_later_repeat_beats_unchanged_counters(self):
        key = self.image(self.actual[:-1] + b"\x7e")
        self.draw["planes"][0]["outputs"][2]["sha"] = key
        with self.assertRaisesRegex(ValueError, "render 2 .* differing words = 1"):
            self.read()

    def test_corrupt_short_extended_and_unbound_files(self):
        key = self.draw["planes"][0]["original"]
        f = self.root / (key + ".samples")
        for replacement in [self.base, self.actual[:-1], self.actual + bytes(4)]:
            f.write_bytes(replacement)
            with self.assertRaises(ValueError):
                self.read()
        f.write_bytes(self.actual)
        self.pins[f.name] = "0" * 64
        with self.assertRaisesRegex(ValueError, "unbound"):
            self.read()

    def test_no_color_written_cannot_pass_as_depth_only(self):
        self.draw["planes"].reverse()
        for i, plane in enumerate(self.draw["planes"]):
            plane["slot"] = i
        self.summary["changed"].reverse()
        with self.assertRaisesRegex(ValueError, "no color writes"):
            self.read()

    def test_order_identity_pins_and_counters(self):
        config = self.plan["draws"][self.tag]
        for obj, key, wrong in [
            (self.receipt, "complete", False), (self.receipt, "control_match", 1),
            (self.receipt, "exit", False), (self.plan, "version", True),
            (config, "save", False), (config, "order", ["signed", "signed"]),
            (self.summary, "changed", [3, 1]), (self.summary, "order", self.order[:-1]),
            (self.summary, "differences", []), (self.draw, "argumentsEqual", False),
            (self.draw, "gpuSuccess", 1), (self.draw, "recipe", "c" * 32),
            (self.draw, "frame", 29), (self.draw, "ordinal", True),
            (self.draw["renders"][2], "name", "signed"),
            (self.draw["attachments"][0], "width", 0),
            (self.draw["planes"][0], "writtenDiff", 4),
            (self.draw["planes"][1], "slot", 0), (self.draw["planes"][1], "outputs", []),
            (self.draw["planes"][1]["outputs"][-1], "differences", 1),
            (self.draw["planes"][0]["outputs"][2], "changed", 1),
        ]:
            with self.subTest(field=key):
                old = obj[key]
                obj[key] = wrong
                try:
                    with self.assertRaises(ValueError):
                        self.read()
                finally:
                    obj[key] = old
        with self.assertRaisesRegex(ValueError, "receipt.json"):
            self.read(expected="0" * 64)
        with self.assertRaisesRegex(ValueError, "incomplete attachments"):
            self.read(slots=6)

    def test_malformed_image_key_and_duplicate_fields(self):
        self.draw["planes"][0]["preimage"] = "../escape"
        with self.assertRaisesRegex(ValueError, "image key"):
            self.read()
        with self.assertRaisesRegex(ValueError, "duplicate"):
            json.loads('{"writtenDiff": 4, "writtenDiff": 3}', object_pairs_hook=reader.unique)
