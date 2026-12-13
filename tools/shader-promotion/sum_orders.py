"""Enumerate finite binary32 sum-of-products results with exact integer rounding."""
import argparse
from dataclasses import dataclass
from functools import lru_cache
import json
from pathlib import Path
import re


SIGN = 1 << 31
INFINITY = 0x7F800000


def word(value):
    if not isinstance(value, str) or not re.fullmatch(r"[a-fA-F0-9]{8}", value):
        raise ValueError("expected eight hexadecimal digits per binary32 word")
    bits = int(value, 16)
    if (bits & ~SIGN) >= INFINITY:
        raise ValueError("nonfinite binary32 input")
    return bits


def decode(bits):
    """Signed integer in units of 2^-149. Zero signs are carried separately."""
    exponent = (bits >> 23) & 255
    significand = bits & 0x7FFFFF
    if exponent:
        significand |= 1 << 23
    magnitude = significand << max(exponent - 1, 0)
    return -magnitude if bits & SIGN else magnitude


def rounded(value, negative_zero=False):
    """Round from 2^-298 units to nearest binary32, ties to even."""
    sign = SIGN if value < 0 or (not value and negative_zero) else 0
    magnitude = abs(value)
    shift = max(149, magnitude.bit_length() - 24)
    kept, remainder = divmod(magnitude, 1 << shift)
    half = 1 << (shift - 1)
    if remainder > half or (remainder == half and kept & 1):
        kept += 1
    # Addition folds in the hidden bit, including carries into a new binade.
    result = ((shift - 149) << 23) + kept
    if result >= INFINITY:
        raise ValueError("binary32 overflow in candidate space")
    return result | sign


def validate_tree(tree, n):
    splits = {}

    def visit(node):
        if type(node) is int and 0 <= node < n:
            return 1 << node
        if not isinstance(node, list) or len(node) != 2:
            raise ValueError("expected a pair of subtrees or a valid product index")
        left, right = map(visit, node)
        if left & right:
            raise ValueError("repeated product index")
        splits[left | right] = left, right
        return left | right

    if visit(tree) != (1 << n) - 1:
        raise ValueError("missing product index")
    return splits


def partitions(mask):
    # Break addition symmetry by placing the lowest set bit on the left.
    first = mask & -mask
    left = (mask - 1) & mask
    while left:
        if left & first:
            yield left, mask ^ left
        left = (left - 1) & mask


@dataclass
class Witness:
    count: int
    expression: str


def schedules(products, splits, contract, reorder):
    """Keep one witness per distinct word while counting every schedule."""
    @lru_cache(maxsize=None)
    def solve(mask):
        if mask in products:
            exact, sign = products[mask]
            return {rounded(exact, sign): Witness(1, str(mask.bit_length() - 1))}
        results = {}

        def insert(value, sign, count, expression):
            bits = rounded(value, sign)
            if bits in results:
                results[bits].count += count
            else:
                results[bits] = Witness(count, expression)

        choices = partitions(mask) if reorder else [splits[mask]]
        for left, right in choices:
            a, b = solve(left), solve(right)
            for x, u in a.items():
                for y, v in b.items():
                    insert((decode(x) + decode(y)) << 149, x & y & SIGN,
                           u.count * v.count, "+" + u.expression + v.expression)
            if contract:
                for leaf, others in ((left, b), (right, a)):
                    if leaf in products:
                        exact, sign = products[leaf]
                        prefix = "*" + str(leaf.bit_length() - 1)
                        for z, v in others.items():
                            insert(exact + (decode(z) << 149), sign & z,
                                   v.count, prefix + v.expression)
        return results

    try:
        return solve((1 << len(products)) - 1)
    finally:
        solve.cache_clear()


def analyze(data):
    if not isinstance(data, dict) or data.keys() != {"pairs", "tree", "observed"}:
        raise ValueError("expected pairs, tree and observed fields")
    pairs = data["pairs"]
    if not isinstance(pairs, list) or not 2 <= len(pairs) <= 6:
        raise ValueError("expected two through six products")
    products = {}
    for i, pair in enumerate(pairs):
        if not isinstance(pair, list) or len(pair) != 2:
            raise ValueError("expected two factors per product")
        a, b = map(word, pair)
        products[1 << i] = decode(a) * decode(b), (a ^ b) & SIGN
    observed = word(data["observed"])
    splits = validate_tree(data["tree"], len(products))
    exact = sum(value for value, _ in products.values())

    def error(bits):
        return abs((decode(bits) << 149) - exact)

    def report(contract, reorder):
        table = schedules(products, splits, contract, reorder)
        closest = min(table, key=lambda x: (error(x), x))
        match = table.get(observed)
        return {
            "schedules": sum(w.count for w in table.values()),
            "distinct_words": len(table),
            "observed_count": match.count if match else 0,
            "observed_witness": match.expression if match else None,
            "closest_word": f"{closest:08x}",
            "closest_witness": table[closest].expression,
            "closest_abs_error": str(error(closest)),
        }

    once = rounded(exact, all(sign for _, sign in products.values()))
    return {
        "error_unit": "2^-298",
        "observed": f"{observed:08x}",
        "observed_abs_error": str(error(observed)),
        "rounded_once": f"{once:08x}",
        "split": report(False, False),
        "contractions": report(True, False),
        "reassociations": report(True, True),
    }


def unique_object(items):
    result = dict(items)
    if len(result) != len(items):
        raise ValueError("duplicate field")
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("input", type=Path)
    args = parser.parse_args()
    try:
        document = json.loads(args.input.read_bytes(), object_pairs_hook=unique_object)
        print(json.dumps(analyze(document), indent=2))
    except (OSError, ValueError, RecursionError) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    main()
