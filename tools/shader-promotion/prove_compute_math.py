"""Check compute shader arithmetic and its counterexamples offline.

Run with Python 3 and z3-solver. No GPU, shader blobs or captures required.
This proves the arithmetic under the matcher's preconditions, not that the
compiler recognized the right instructions or emitted the right Metal.
"""

from math import gcd

import z3 as z


F32 = z.Float32()
RNE = z.RNE()
ONE = z.FPVal(1, F32)
ZERO = z.FPVal(0, F32)
SIGN = 0x80000000


def word(bits):
    return z.fpBVToFP(z.BitVecVal(bits, 32), F32)


def on_grid(x):
    scaled = z.fpMul(RNE, z.fpAbs(x), z.FPVal(1 << 24, F32))
    return z.And(
        z.fpLEQ(z.fpAbs(x), ONE),
        z.fpToIEEEBV(x) != SIGN,  # Exact cancellation gives +0, never -0.
        z.fpEQ(scaled, z.fpRoundToIntegral(RNE, scaled)),
    )


def different(x, y, *, keep_sign=True):
    ax, ay = z.fpAbs(x), z.fpAbs(y)
    cx, cy = z.fpSub(RNE, ONE, ax), z.fpSub(RNE, ONE, ay)
    fold = z.fpLT(z.fpSub(RNE, cx, ay), ZERO)

    def mismatch(coord, magnitude, complement):
        sign = z.If(z.fpLT(coord, ZERO), -ONE, ONE)
        guest = z.If(fold, z.fpMul(RNE, sign, complement), coord)
        minimum = z.fpToIEEEBV(z.fpMin(magnitude, complement))
        bits = z.fpToIEEEBV(coord)
        rewritten = minimum | (bits & SIGN)
        if not keep_sign:
            rewritten = z.If(minimum == 0, minimum, rewritten)
        # IEEE equality would hide the sign of a zero produced at the edge.
        return z.fpToIEEEBV(guest) != rewritten

    return z.Or(mismatch(x, ax, cy), mismatch(y, ay, cx))


def check(name, condition, expected):
    solver = z.SolverFor("QF_FP")
    solver.set(timeout=60_000)
    solver.add(condition)
    result = solver.check()
    if result != expected:
        detail = solver.model() if result == z.sat else solver.reason_unknown()
        raise RuntimeError(f"{name}: expected {expected}, got {result}: {detail}")
    print(f"{name}: {result}")


def table_rows():
    # Model the original widened byte check independently of the optimized
    # 32-bit word check. A descriptor may end in the middle of a word.
    row, size = z.BitVecs("row size", 32)
    bound = z.Bool("bound")
    first = row * 4
    wide = z.ZeroExt(32, row) * 16
    failures = []
    for mask in range(16):
        if not mask & (mask - 1):
            continue
        extent = 4 * mask.bit_length()
        admitted = z.ULE(wide + extent, 0xffffffff)
        complete = z.And(bound, z.UGE(size, first * 4 + extent))
        for lane in range(4):
            if not mask & (1 << lane):
                continue
            original = z.And(bound, z.UGE(z.ZeroExt(32, size), wide + 4 * (lane + 1)))
            partial = z.And(bound, z.ULT(first + lane, z.LShR(size, 2)))
            failures.append(z.And(admitted, z.Or(
                original != z.Or(complete, partial),
                z.ZeroExt(32, first + lane) * 4 != wide + 4 * lane,
            )))
    check("table row bound or word address differs", z.Or(*failures), z.unsat)
    # Two live lanes can still require all four words.
    check("population count admits a short YW row",
          z.And(bound, z.UGE(size, 8), z.ULT(size, 16)), z.sat)


def half_carry():
    h = z.BitVec("half_operand", 32)
    carry = ((h & 0x7c00) + 0x0400) & 0x8000
    safe = z.Extract(15, 0, h ^ z.LShR(carry, 1))
    value = z.fpToFP(RNE, z.fpBVToFP(safe, z.Float16()), F32)
    widened = z.fpToIEEEBV(value) | (carry << 15)
    # Construct special values as words so that signaling NaN payloads
    # never pass through the solver's unspecified NaN-to-bits conversion.
    original = z.fpBVToFP(z.Extract(15, 0, h), z.Float16())
    expected = z.If((h & 0x7c00) == 0x7c00,
                    ((h & 0x8000) << 16) | 0x7f800000 | ((h & 1023) << 13),
                    z.fpToIEEEBV(z.fpToFP(RNE, original, F32)))
    check("nonfinite conversion or changed half bits",
          z.Or((safe & 0x7c00) == 0x7c00, widened != expected), z.unsat)


def half_pairs():
    w = z.BitVec("packed_halves", 32)
    flags = ((w & 0x7c007c00) + 0x04000400) & 0x80008000
    safe = w ^ z.LShR(flags, 1)
    for lane, restore in enumerate([flags << 15, z.LShR(flags & SIGN, 1)]):
        h = z.LShR(w, 16 * lane) & 0xffff
        isolated = ((h & 0x7c00) + 0x0400) & 0x8000
        part = z.Extract(16 * lane + 15, 16 * lane, safe)
        # Compose with half_carry's proof for the same scalar operand.
        check(f"cross-lane interference in half {lane}",
              z.Or(part != z.Extract(15, 0, h ^ z.LShR(isolated, 1)),
                   restore != isolated << 15), z.unsat)
    check("missing upper carry mask contaminates output",
          z.LShR(flags, 1) != z.LShR(flags & SIGN, 1), z.sat)


def quiet_pairs():
    w = z.BitVec("quiet_word", 32)
    flags = ((w & 0x7fff7fff) + 0x03ff03ff) & 0x80008000
    for offset in (0, 16):
        lane = z.Extract(offset + 15, offset, w)
        result = z.Extract(offset + 15, offset, w | z.LShR(flags, 6))
        nan = z.UGT(lane & 0x7fff, 0x7c00)
        check(f"quiet mask at bit {offset}",
              result != z.If(nan, lane | 0x200, lane), z.unsat)
    a, b = z.FPs("quiet_a quiet_b", F32)
    for i, term in enumerate([a + b, a - b, b - a, a * b]):
        check(f"NaN propagation {i}",
              z.And(z.fpIsNaN(a), z.Not(z.fpIsNaN(term))), z.unsat)
    check("numeric maximum discards payload",
          z.And(z.fpIsNaN(a), z.fpToIEEEBV(z.If(z.fpGEQ(a, ZERO), a, ZERO)) != 0), z.unsat)


def coordinates():
    # The mask and positive scale bound the separately rounded product by
    # 2. Quantify over *all* possible binary32 products in that interval.
    product = z.FP("product", F32)
    check(
        "split decode outside the signed grid",
        z.And(z.fpGEQ(product, ZERO), z.fpLEQ(product, z.FPVal(2, F32)),
              z.Not(on_grid(z.fpSub(RNE, product, ONE)))),
        z.unsat,
    )
    x, y = z.FPs("x y", F32)
    check("fold bit mismatch", z.And(on_grid(x), on_grid(y), different(x, y)), z.unsat)

    # Demand actual counterexamples when the hypotheses or the rewrite
    # change. Reuse the same comparison, including both output components.
    check("off-grid diagonal", different(word(0x3E800001), word(0x3F400000)), z.sat)
    scale = word(0x3A000801)
    index = z.FPVal(4095, F32)
    split = z.fpSub(RNE, z.fpMul(RNE, index, scale), ONE)
    fused = z.fpFMA(RNE, index, scale, -ONE)
    check(
        "contracted endpoint",
        z.And(z.fpEQ(split, ONE), z.fpGT(fused, ONE), different(-ONE, fused)),
        z.sat,
    )
    check("lost negative zero", different(-ONE, ONE, keep_sign=False), z.sat)


def product_order():
    # Four fast products in definition order. The last two cancel.
    # (1 + 2^-23)(1 - 2^-23) rounds to 1 before the split subtraction.
    # A fused chain preserves the residual. This difference is permitted
    # only for refactorable arithmetic, never for an exact substitution.
    a, b = word(0x3F800001), word(0x3F7FFFFE)
    mul = lambda x, y: z.fpMul(RNE, x, y)
    add = lambda x, y: z.fpAdd(RNE, x, y)
    fma = lambda x, y, c: z.fpFMA(RNE, x, y, c)
    split = add(add(mul(a, b), mul(-ONE, ONE)), add(mul(ONE, ONE), mul(-ONE, ONE)))
    chain = fma(a, b, fma(-ONE, ONE, fma(ONE, ONE, mul(-ONE, ONE))))
    check(
        "ordered products change a split result",
        z.And(z.fpToIEEEBV(split) == 0, z.fpEQ(chain, z.FPVal(-(2**-46), F32))),
        z.sat,
    )
    # The dot fixture moves the inexact product through every lane.
    # In X it is the seed, so the residual disappears. In later lanes
    # it cancels the accumulator in a single operation.
    failures = []
    for lane in range(4):
        terms = [(ZERO, ZERO)] * 4
        terms[int(lane == 0)] = (-ONE, ONE)
        terms[lane] = (a, b)
        acc = mul(*terms[0])
        for i in range(1, 4):
            acc = fma(*terms[i], acc)
            expected = -ONE if lane > i else ZERO if lane == 0 else z.FPVal(-(2**-46), F32)
            failures.append(z.fpToIEEEBV(acc) != z.fpToIEEEBV(expected))
    check("dot2/3/4 lane residual differs", z.Or(*failures), z.unsat)
    largest = word(0x7F7FFFFF)
    two = z.FPVal(2, F32)
    check(
        "contraction hides an intermediate overflow",
        z.And(z.fpIsInf(add(mul(largest, two), -largest)),
              z.fpEQ(fma(largest, two, -largest), largest)),
        z.sat,
    )


def unit_ratio():
    # The fast function never sees a zero, infinity, NaN or subnormal.
    m = z.BitVec("unit_y", 32) & 0x7fffffff
    inside = z.ULE(m - 0x00800000, 0x7e000000)
    small, large = z.ULT(m, 0x00800000), z.UGT(m, 0x7e800000)
    u = z.If(small, 0x00800000, z.If(large, 0x7e800000, m))
    check("unit endpoint selection differs from reciprocal guard",
          inside != z.Not(z.Or(small, large)), z.unsat)
    check("unit fast input escapes or changes in range",
          z.Or(z.ULT(u, 0x00800000), z.UGT(u, 0x7e800000),
               z.And(inside, u != m)), z.unsat)
    # The next divisor above 2^126 is (2^23+1)*2^103. In units of
    # 2^-149 its reciprocal is 2^46/(2^23+1), below the last midpoint.
    n = z.Int("unit_significand")
    check("large unit reciprocal rounds to a normal",
          z.And(n >= 2**23 + 1, 2**47 >= (2**24 - 1)*n), z.unsat)


def storage_rounding():
    # Even a correctly rounded reciprocal can change a binary16 store.
    # Direct division lands on the tie above the even half 0x3c92.
    x = z.FPVal(15 * 2341 / 2048, F32)
    y = z.FPVal(15, F32)
    direct = z.fpDiv(RNE, x, y)
    scaled = z.fpMul(RNE, x, z.fpDiv(RNE, ONE, y))
    check(
        "reciprocal multiply crosses a binary16 midpoint",
        z.And(z.fpEQ(direct, z.FPVal(2341 / 2048, F32)),
              z.fpToIEEEBV(z.fpToFP(RNE, direct, z.Float16())) == 0x3C92,
              z.fpToIEEEBV(z.fpToFP(RNE, scaled, z.Float16())) == 0x3C93),
        z.sat,
    )

    # The product contains a 2^-25 term. A separate multiply loses it.
    # At the sum, the split path ties at a binary32 midpoint, while the
    # contracted path rounds one step higher. This straddles the midpoint
    # between 1 and the next stored value for each destination precision.
    a = z.FPVal(1 + 2**-12, F32)
    b = z.FPVal(1 + 2**-13, F32)
    for bits in (10, 6, 5):
        midpoint = 1 + 2**(-bits - 1)
        c = z.FPVal(midpoint - 1 - 2**-12 - 2**-13 + 2**-24, F32)
        split = z.fpAdd(RNE, z.fpMul(RNE, a, b), c)
        fused = z.fpFMA(RNE, a, b, c)
        # For these positive normals the sign bit is always clear, so
        # a signed format models the unsigned packed channels as well.
        dst = z.FPSort(5, bits + 1)
        check(
            f"contraction changes a {bits}-fraction-bit store",
            z.And(z.fpEQ(split, z.FPVal(midpoint, F32)),
                  z.fpEQ(fused, z.FPVal(midpoint + 2**-23, F32)),
                  z.fpEQ(z.fpToFP(RNE, split, dst), z.FPVal(1, dst)),
                  z.fpEQ(z.fpToFP(RNE, fused, dst), z.FPVal(1 + 2**-bits, dst))),
            z.sat,
        )
        # Hold the rounded seed and both FMA sites fixed. Below 1 the
        # spacing is 2^-24: adding the small term first loses its 2^-26
        # tail. Adding it last instead crosses the destination midpoint.
        seed = z.FPVal(0.5, F32)
        large = z.FPVal(midpoint - 0.5, F32)
        small = z.FPVal(2**-24 + 2**-26, F32)

        def accumulate(first, last):
            return z.fpFMA(RNE, last, ONE, z.fpFMA(RNE, first, ONE, seed))

        early = accumulate(small, large)
        late = accumulate(large, small)
        check(
            f"reordering two FMAs changes a {bits}-fraction-bit store",
            z.And(z.fpEQ(early, z.FPVal(midpoint, F32)),
                  z.fpEQ(late, z.FPVal(midpoint + 2**-23, F32)),
                  z.fpEQ(z.fpToFP(RNE, early, dst), z.FPVal(1, dst)),
                  z.fpEQ(z.fpToFP(RNE, late, dst), z.FPVal(1 + 2**-bits, dst))),
            z.sat,
        )


def zero_level():
    # Only the extra branch needs proof. A zero limits word already used
    # the hardware fetch, including extended samplers on untagged views.
    view, sampler = z.BitVecs("view sampler", 64)
    limits = z.Extract(63, 32, sampler)
    extended = z.Extract(31, 24, limits) == 0x4E
    packed = z.Extract(63, 32, view) != 0
    old_hardware = z.Or(limits == 0, z.And(extended, z.Not(packed)))
    mask = (1 << 44) - 1
    added = z.And(z.Not(old_hardware), view == 0, (sampler & mask) == 0)
    bias = z.fpBVToFP(z.Extract(31, 0, sampler), F32)
    floor = z.fpBVToFP(z.Extract(31, 0, view), F32)

    def endpoint(msb, lsb):
        n = z.fpUnsignedToFP(RNE, z.Extract(msb, lsb, limits), F32)
        return z.fpMul(RNE, n, z.FPVal(1 / 64, F32))

    lo = endpoint(11, 0)
    last = z.BitVec("last_mip", 32)
    hi = z.fpMin(endpoint(23, 12), z.fpUnsignedToFP(RNE, last, F32))
    requested = z.fpAdd(RNE, ZERO, bias)
    with_floor = z.fpMax(floor, z.fpMin(hi, requested))

    def clamped(level):
        return z.fpMin(hi, z.fpMax(lo, z.fpMin(hi, level)))

    check(
        "new hardware route changes the filter or mip",
        z.And(added, z.Or(packed, extended, z.fpToIEEEBV(clamped(requested)) != 0,
                          z.fpToIEEEBV(clamped(with_floor)) != 0)),
        z.unsat,
    )
    # Dropping the low bit of the sampler minimum admits a 1/64 clamp.
    linear = (0xA1 << 24) | ((31 * 64) << 12) | 1
    check(
        "missed fractional mip minimum",
        z.And(view == 0, sampler == (linear << 32), last == 1,
              (sampler & (mask ^ (1 << 32))) == 0, z.Not(added),
              z.fpEQ(clamped(requested), z.FPVal(1 / 64, F32))),
        z.sat,
    )

    # A tagged plane uses integer reads. Decode the original address
    # modes and LOD independently, before restricting to the view extent.
    spatial = z.BitVec("spatial", 64)
    fast = z.And(packed, z.Extract(31, 0, view) == 0, (sampler & mask) == 0,
                 limits != 0, z.Not(extended), (spatial & 255) == 1)
    x = z.Extract(4, 2, spatial) ^ 3
    y = z.Extract(7, 5, spatial) ^ 3
    ordinary_lod = z.fpMax(lo, z.fpMin(endpoint(23, 12), requested))
    check(
        "packed endpoint changes the spatial filter, address or mip",
        z.And(fast, z.Or(z.Extract(1, 0, spatial) != 1, x != 3, y != 3,
                         z.fpGT(floor, ZERO), z.fpToIEEEBV(ordinary_lod) != 0)),
        z.unsat,
    )
    # The hardware option changes spatial rounding only. It admits a
    # subset of the proven planar endpoint, excluding anisotropy.
    tag = z.Extract(63, 56, sampler)
    hardware = z.And(packed, z.Extract(31, 0, view) == 0, (sampler & mask) == 0,
                     z.Or(tag == 0xA1, tag == 0xA3), (spatial & 255) == 1)
    check("hardware plane escapes the mip-zero proof", z.And(hardware, z.Not(fast)), z.unsat)
    point = z.And(packed, z.Extract(31, 0, view) == 0, (sampler & mask) == 0,
                  z.Or(tag == 0xA1, tag == 0xA3), (spatial & 255) == 0)
    check("snapped point changes address, filter or mip",
          z.And(point, z.Or(x != 3, y != 3, z.Extract(1, 0, spatial) != 0,
                            z.fpToIEEEBV(ordinary_lod) != 0)), z.unsat)
    # Bias by an even 2^23 in the unit-spacing binade. Negative inputs
    # already clamp to texel 0; a snapped +1 must clamp to the last texel.
    n, steps = z.Ints("extent steps")
    clamp = lambda i: z.If(i < 0, 0, z.If(i >= n, n - 1, i))
    check("snapped point clamp or bias exceeds the exact range",
          z.And(n >= 1, n <= 16384, steps >= 0,
                z.Or((1 << 23) + 256 * n >= (1 << 24), clamp(-steps / 256) != 0,
                     z.And(steps >= 256 * n, clamp(steps / 256) != n - 1))), z.unsat)
    depth_mode = z.Extract(10, 8, spatial) ^ 3
    volume = z.And(packed, z.Extract(31, 0, view) == 0, (sampler & mask) == 0,
                   z.Or(tag == 0xA1, tag == 0xA3), (spatial & 2047) == 1)
    check("volume admits a non-clamp axis or escapes the plane proof",
          z.And(volume, z.Or(depth_mode != 3, z.Not(hardware))), z.unsat)
    check("plane guard alone admits wrap on Z",
          z.And(hardware, depth_mode == 1, z.Not(volume)), z.sat)
    check("packed endpoint also admits anisotropy", z.And(fast, tag == 0xB2, z.Not(hardware)), z.sat)
    # A 1/256 interpolation between consecutive values in e5m6 need
    # not fit in a half. No proof of the mip implies identical colors.
    tap = z.FPVal(1 + 2**-14, F32)
    rounded = z.fpToFP(RNE, z.fpToFP(RNE, tap, z.Float16()), F32)
    check("spatial rounding can change a channel", z.And(hardware, z.Not(z.fpEQ(tap, rounded))), z.sat)
    # Dropping the Y check can map the negative half-texel to the last
    # row rather than the first on a multi-row texture.
    check(
        "checking X alone admits wrap on Y",
        z.And((spatial & 31) == 1, y == 1, z.Not((spatial & 255) == 1)),
        z.sat,
    )


def gather_snap():
    # q = exact reduced product in 1/256 texel units. A single FMA
    # rounds q+bias on the integer grid, including at the two endpoints.
    q = z.Real("gather_q")
    n, biased, shifted = z.Ints("extent biased shifted")
    bias = 3 << 22

    def rounds(x, i):
        d = z.Abs(x - i)
        return z.Or(d < z.Q(1, 2), z.And(d == z.Q(1, 2), i % 2 == 0))

    solver = z.Solver()
    solver.set(timeout=60_000)
    solver.add(n >= 1, n <= 16384, q >= -256*n, q <= 256*n,
               rounds(q + bias, biased), rounds(q - 128, shifted),
               z.Or(biased < 1 << 23, biased > 1 << 24, biased - bias != shifted + 128))
    if solver.check() != z.unsat:
        raise RuntimeError("unproved gather spacing or tie translation")
    print("gather spacing and tie translation: unsat")
    b = z.BitVec("biased_bits", 32)
    check("gather right tap including both endpoints",
          z.And(z.UGE(b, 0x4B000000), z.ULE(b, 0x4B800000),
                z.LShR(b + 128, 8) - 0x4B4000 != ((b - 0x4B400080) >> 8) + 1),
          z.unsat)


def planes():
    # After removing q low bits, a weighted sum of four nonnegative
    # w-bit integers is at most (2**w - 1) * 2**(16 - q). Check the
    # largest admitted w for each XY pair, including every zero weight.
    for x in range(256):
        for y in range(256):
            weights = (x * y, (256 - x) * y, x * (256 - y), (256 - x) * (256 - y))
            product = (x | 256) * (y | 256)
            divisor = product & -product
            q = divisor.bit_length() - 1
            width = 8 + q
            if sum(weights) != 65536 or gcd(*weights) != divisor:
                raise RuntimeError(f"bad XY divisor at {x}, {y}")
            if ((1 << width) - 1) * sum(weights) // divisor >= 1 << 24:
                raise RuntimeError(f"XY bound exceeds binary32 precision at {x}, {y}")
    print("XY weight and width bounds: 65536 pairs")

    # An independent exactness test: directed roundings agree precisely
    # when the real difference is representable. Numeric equality here
    # intentionally accepts the opposite signs of zero on cancellation.
    hi, lo = z.FPs("hi lo", F32)
    delta = z.fpSub(RNE, hi, lo)
    accepted = z.fpEQ(z.fpSub(RNE, hi, delta), lo)
    exact = z.fpEQ(z.fpSub(z.RTP(), hi, lo), z.fpSub(z.RTN(), hi, lo))
    check(
        "plane difference guard disagrees with exact subtraction",
        z.And(z.fpGEQ(lo, ZERO), z.fpGEQ(hi, lo),
              z.fpLEQ(hi, z.FPVal(65536, F32)), accepted != exact),
        z.unsat,
    )

    # 32 and 2^-20 are exact plane samples. The unrounded numerator is
    # 32 * 2^20 + 255 in units of 2^-28. Round the rational only once.
    a, b = z.FPVal(32, F32), z.FPVal(2**-20, F32)
    naive = z.fpFMA(RNE, z.fpSub(RNE, b, a), z.FPVal(255 / 256, F32), a)
    reference = z.fpRealToFP(RNE, z.Q((32 << 20) + 255, 1 << 28), F32)
    check(
        "wrong color without difference guard",
        z.And(z.Not(z.substitute(accepted, (hi, a), (lo, b))),
              z.Not(z.fpEQ(naive, reference))),
        z.sat,
    )



def terminal_tiles():
    # Coordinates wrap as i32. Only the low bit matters for separation
    # within one thread. Other threads may have the same shifted base.
    x, y = z.BitVecs("tile_x tile_y", 32)

    def collision(a, b):
        points = [(a, b), (a | 1, b), (a, b | 1), (a | 1, b | 1)]
        return z.Not(z.Distinct(*(z.Concat(i, j) for i, j in points)))

    check("terminal tile has four texels", collision(x << 1, y << 1), z.unsat)
    check("unshifted horizontal base may alias", collision(x, y << 1), z.sat)
    check("unshifted vertical base may alias", collision(x << 1, y), z.sat)



def ratio_residuals():
    # These are rounded ratios, not the original numerators. The matcher
    # does not establish a range. Even on the unit simplex, each order can
    # be closer. The two witnesses below use exact powers of two.
    tiny = z.FPVal(2.0**-25, F32)
    half = z.FPVal(0.5, F32)
    for x, expected, label in [
        (tiny, True, "grouped"),
        (half, False, "ordered"),
    ]:
        ordered = z.fpSub(RNE, z.fpSub(RNE, ONE, x), tiny)
        grouped = z.fpSub(RNE, ONE, z.fpAdd(RNE, x, tiny))
        # The exact answer in both cases is the predecessor of 1 or 1/2.
        target = word(0x3F7FFFFF if expected else 0x3EFFFFFF)
        right, wrong = (grouped, ordered) if expected else (ordered, grouped)
        check(
            f"only the {label} residual is exact",
            z.Or(z.Not(z.fpEQ(right, target)), z.fpEQ(wrong, target)),
            z.unsat,
        )

    # Conditional error bound for round-to-nearest in [-1, 1], where
    # half of the largest binary32 spacing is 2^-25. Model each rounding
    # independently so the proof also covers a first step rounded upward.
    x, y, p, t, a, b = z.Reals("x y partial total ordered grouped")
    eps = z.RealVal(1) / (1 << 25)
    exact = 1 - x - y
    solver = z.SolverFor("QF_LRA")
    solver.set(timeout=60_000)
    solver.add(x >= 0, y >= 0, x + y <= 1, p >= 0, p <= 1, t >= 0, t <= 1)
    solver.add(z.Abs(p - (1 - x)) <= eps, z.Abs(t - (x + y)) <= eps)
    solver.add(z.Abs(a - (p - y)) <= eps, z.Abs(b - (1 - t)) <= eps)
    solver.add(z.Or(z.Abs(a - exact) > 2 * eps, z.Abs(b - exact) > 2 * eps))
    result = solver.check()
    if result != z.unsat:
        raise RuntimeError(f"unit simplex residual bound: {result}")
    print("unit simplex residual bound: unsat")


def uniform_cube():
    # Positions are already snapped to 8 fractional bits. Prove that the
    # non-integral interior test admits only two live, in-bounds taps per axis.
    p, side = z.Ints("cube_fixed cube_side")
    check("uniform cube reads an unused or out-of-bounds neighbor",
          z.And(side >= 1, side <= 16384, p >= 0, p < 256 * (side - 1),
                p % 256 != 0, z.Or(p / 256 < 0, p / 256 + 1 >= side,
                                   p % 256 < 1, p % 256 > 255)), z.unsat)
    x, y, a = z.Ints("cube_x cube_y cube_units")
    weights = [(256-x)*(256-y), x*(256-y), (256-x)*y, x*y]
    check("uniform half numerator differs or exceeds signed accumulation",
          z.And(x > 0, x < 256, y > 0, y < 256, z.Abs(a) <= 65504 << 24,
                z.Or(sum(a*w for w in weights) != a*65536,
                     z.Abs(a*65536) >= 1 << 63)), z.unsat)
    # The wide accumulator preserves -0 only when every live tap is -0.
    check("numeric equality ignores mixed zero signs",
          z.And(z.fpEQ(word(SIGN), ZERO), z.fpToIEEEBV(ZERO) != SIGN), z.sat)


def cached_cube():
    # The home tap always participates. The two edge taps are live only
    # along non-collapsed axes. At corners the diagonal weight is split
    # between the three real texels, so no fourth read is needed.
    x, y, a = z.Ints("cached_x cached_y cached_units")
    bounds = z.And(x >= 0, x < 256, y >= 0, y < 256, z.Abs(a) <= 65504 << 24)
    for corner in [False, True]:
        scale = 3 if corner else 1
        extra = x*y if corner else 0
        w = [scale*(256-x)*(256-y) + extra,
             scale*x*(256-y) + extra, scale*(256-x)*y + extra,
             z.IntVal(0) if corner else x*y]
        reads = [True, x != 0, y != 0, z.And(not corner, x*y != 0)]
        total = scale*65536
        check(f"cached cube live taps or weight, corner={corner}",
              z.And(bounds, z.Or(*[(v > 0) != read for v, read in zip(w, reads)],
                                  sum(w) != total, z.Abs(a*total) >= 1 << 63,
                                  sum(v*a for v in w) != total*a)), z.unsat)


def half_narrow():
    # The finite path truncates toward zero and clamps overflow. Z3 leaves
    # NaN payloads unspecified, so compare those as integer words instead.
    bits = z.BitVec("float_bits", 32)
    mag = bits & 0x7fffffff
    sign = z.LShR(bits, 16) & 0x8000
    shift = 126 - z.LShR(mag, 23)
    small = z.LShR((mag & 0x7fffff) | 0x800000, z.If(z.ULT(shift, 24), shift, 24))
    normal = z.LShR(z.If(z.ULT(mag, 0x477fffff), mag, 0x477fffff), 13) - 0x1c000
    upper = z.LShR(mag, 13) - 0x38000
    limit = z.If(z.UGT(mag, 0x7f800000), z.BitVecVal(0x7c01, 32), 0x7c00)
    special = z.If(z.UGT(upper, limit), upper, limit)
    packed = sign | z.If(z.ULT(mag, 0x38800000), small,
                         z.If(z.ULT(mag, 0x7f800000), normal, special))
    half = z.fpToFP(z.RTZ(), z.fpBVToFP(bits, F32), z.Float16())
    payload = z.LShR(mag & 0x7fffff, 13)
    expected = z.If(z.UGT(mag, 0x7f800000),
                    sign | 0x7c00 | z.If(payload == 0, 1, payload),
                    z.ZeroExt(16, z.fpToIEEEBV(half)))
    check("bounded pack differs from legacy RTZ", packed != expected, z.unsat)
    check("dropping the last NaN bit can produce infinity",
          z.And(z.UGT(mag, 0x7f800000), payload == 0), z.sat)


def bounded_quotients():
    # For q=x/y, g=RN(x*r) and |r*y-1| <= 2e, |g/q-1| <= E.
    # The exact value before rounding the last FMA differs from q by
    # (q-g)*((1+delta)*r*y-1), where delta is the residual rounding error.
    # Every nonzero residual is a multiple of 2^-39, hence normal.
    from fractions import Fraction
    e = Fraction(1, 1 << 24)
    error = ((1 + 2*e) * (1 + e) - 1)**2
    # A midpoint has an odd 25-bit significand. After cancelling powers
    # of two, equality would require it to divide |x|, at most 65535.
    # In binade k, scaling by 2^(24-k) therefore leaves a distance of
    # at least 1/|y|. Allow one more bit at the lower binade boundary.
    margin = Fraction(1, (1 << 26) * 65535)
    if error >= margin:
        raise RuntimeError("corrected quotient can reach a rounding midpoint")
    print(f"relative quotient error {float(error):.4g} < {float(margin):.4g}")


def masked_extrema():
    # Equivalence ignores NaN payload and zero sign only in the loop.
    # A final +1 restores the seed first if the result is NaN.
    a, b, seed, other = z.BitVecs("acc input seed other", 32)

    def nan(x):
        return z.UGT(x & 0x7fffffff, 0x7f800000)

    def canonical(x):
        return z.If(nan(x), 0x7fc00000, z.If(z.ULE(x & 0x7fffffff, tiny), 0, x))

    def key(x):
        v = canonical(x)
        return z.If(v < 0, ~v, v ^ SIGN)

    def fold(x, y):
        left = z.UGE(key(x), key(y)) if high else z.ULT(key(x), key(y))
        return z.If(z.Or(nan(y), z.And(z.Not(nan(x)), left)), x, y)

    def absorbed(x):
        return canonical(fold(x, seed)) == canonical(x)

    for tiny in (0, 0x7fffff):
        for high in (False, True):
            label = f"{'max' if high else 'min'} cutoff {tiny:#x}"
            r = fold(a, b)
            check(label + " changes equivalence", z.Or(
                canonical(r) != canonical(fold(b, a)),
                z.And(canonical(a) == canonical(other),
                      canonical(r) != canonical(fold(other, b))),
            ), z.unsat)
            check(label + " loses the seed", z.Or(
                z.Not(absorbed(seed)),
                z.And(absorbed(a), z.Not(absorbed(r))),
                z.And(absorbed(a), canonical(fold(a, a)) != canonical(fold(a, seed))),
                z.And(z.Implies(nan(a), a == seed), nan(r), r != seed),
            ), z.unsat)
            check(label + " arbitrary substitute changes output",
                  z.And(absorbed(a), canonical(fold(a, other)) != canonical(a)), z.sat)
    plus_one = z.fpAdd(RNE, ONE, z.fpBVToFP(a, F32))
    check("adding one distinguishes a tiny input",
          z.And(z.ULE(a & 0x7fffffff, 0x7fffff),
                z.fpToIEEEBV(plus_one) != 0x3f800000), z.unsat)


if __name__ == "__main__":
    table_rows()
    half_carry()
    half_pairs()
    quiet_pairs()
    coordinates()
    product_order()
    unit_ratio()
    storage_rounding()
    zero_level()
    gather_snap()
    planes()
    terminal_tiles()
    ratio_residuals()
    uniform_cube()
    cached_cube()
    half_narrow()
    bounded_quotients()
    masked_extrema()
