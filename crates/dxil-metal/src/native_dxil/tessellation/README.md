# Direct3D tessellation on Metal 4

## Fixed-function patterns

`pattern.metal` evaluates one ordered primitive at a time. The hull factors
determine edge counts, interpolation weights, the interior rings and a count
for the whole patch. The mesh stage can then request independent ranges of
primitives without building a device index buffer. Integer coordinates stay in
16.16 through edge reflection and triangle inset calculations. The third
triangle coordinate receives the remainder. Winding changes preserve the
leading vertex. The two isoline factors control density and detail separately.

The [Direct3D 11.3 functional specification](https://microsoft.github.io/DirectX-Specs/d3d/archive/D3D11_3_FunctionalSpec.htm)
describes factor processing in sections 10.13 and 11.7. In particular power
of two preprocessing belongs in the source shader. The fixed-function step
uses integer partitioning for that mode. A nonpositive or NaN outer factor
culls the patch. The factors presented to the domain shader stay unchanged.

## Checking primitive order and coordinates

Run on a physical Metal 4 device from the workspace root.

```sh
MTL_DEBUG_LAYER=1 cargo test -p dxil-metal --lib --target aarch64-apple-darwin -- \
  tessellation_pattern_against_d3d --ignored --test-threads=1 --nocapture
```

This dispatches the same MSL over 2,864 deterministic cases covering the three
domains, all four partition modes, points, isolines, both triangle windings,
mismatched edges, fixed-point ties, culling and maximum factors. It checks the
ordered stream of 2,769,529 primitives against a digest established with
Microsoft's CPU reference. To additionally compare every coordinate directly
and report the first discrepancy, download the separate reference into an
untracked directory and set `PORT_TESS_REFERENCE` for the same test.

```sh
mkdir -p out/reference
base=https://microsoft.github.io/DirectX-Specs/d3d/archive/images/d3d11
for f in tessellator.cpp tessellator.hpp; do
    curl -fsSL "$base/$f" -o "out/reference/$f"
done
xcrun clang++ -std=c++17 -fno-strict-aliasing -Iout/reference \
  crates/dxil-metal/tools/tessellation_reference.cpp -o out/reference/oracle
export PORT_TESS_REFERENCE="$PWD/out/reference/oracle"
```

The files used to establish the digest had these SHA-256 hashes.

```text
5b5db3d1f41e92b6ba3238811f81b1dd48306b2f8fae25f7910e6430d664b26b  tessellator.cpp
5043eaaab95b90d8f1bbf094c9c91a0a313b308c779ec1d23c208d80d94035a9  tessellator.hpp
```

The oracle is a standalone test executable. The compiler, cache and player
have no dependency on the reference sources or executable. This check covers
the tessellator independently of shader translation and rasterization.
