# Check the rounding history of a short sum

Run `python3 tools/shader-promotion/sum_orders.py /path/to/terms.json` with
words from the same channel and operation boundary. Remove any later packing,
scaling or clamping only when you can prove its effect. Here is a cancellation
case in which fusing the first product changes the result.

```json
{
  "pairs": [["3f800001", "3f7ffffe"], ["bf800000", "3f800000"]],
  "tree": [0, 1],
  "observed": "a8800000"
}
```

Each string is an eight-digit hexadecimal binary32 bit pattern. Give two
through six factor pairs. The tree identifies additions with a pair of
children, and products by zero-based index. Use each index exactly once.
For instance `[[0,1],2]` adds the first two products before the third.

The three searches are inclusive.

* `split` rounds each product and addition in the supplied tree.
* `contractions` also permits each addition with a product child to fuse
  that child into a single-rounding multiply-add.
* `reassociations` also considers every binary addition tree on these
  indexed products. It counts commuted additions once. Distinct schedules
  reaching the same word still contribute to its count.

Witnesses use prefix notation. A digit evaluates one rounded product.
`+` adds two expressions. `*` takes a product index and an expression,
adding the exact product to the evaluated expression with one rounding.
The example gives positive zero for the split tree. One of the three
schedules, `*01`, returns the observed −2⁻⁴⁶.

The tool uses integer arithmetic, round-to-nearest ties-to-even and gradual
underflow. `rounded_once` rounds the mathematical sum of the exact products
once. Absolute errors are decimal integer strings in units of 2⁻²⁹⁸ relative
to that mathematical sum. `closest_word` breaks equal-error ties by unsigned
word value. Matching always compares every bit, including the sign of zero.
Any nonfinite input or possible intermediate overflow fails the analysis.

This search describes reachability for fixed inputs. It cannot identify
which expression a GPU executed, authorize a transform under the source
precision flags, model flush-to-zero, or establish end-to-end parity. Keep
the actual readback, original arithmetic flags, and an independent reference
with the result. Counts are combinatorial and carry no timing information.

Run the regressions with
`python3 -m unittest discover -s tools/shader-promotion -p test_sum_orders.py`.
