# Sampling a verified mip endpoint

Run `bash tools/shader-promotion/mip-endpoints/run.sh out/mip-endpoints-01`
on a Mac with Metal 4, Unified Memory, Apple GPU family 9 or later and BC
support. Supply a new directory for each run. The driver saves the sources,
host and compiler versions, AIR, portable library, raw validation messages,
hashes and counts. It compares two fresh processes and checks the validation
state of each actual compute pipeline.

For a normalized 2D texture with matching minification and magnification
filters and a view with L levels, compare explicit level zero and level 15
to zero and L − 1 respectively. The latter pair uses the physical mip
count of the view. A sampler with minimum zero and maximum at least L − 1
keeps those endpoints available. Metal applies its
[maximum sampler clamp](https://developer.apple.com/documentation/metal/mtlsamplerdescriptor/lodmaxclamp)
to explicit levels too. The compiler must separately prove that the
original request **after bias** lands on the endpoint, that the view is
live, and that L is in range. This probe does not establish those facts.

The parent texture is 16,384 × 4 with 15 levels. Each of the 29 subviews
extends either from the first mip or to the last. Each has 36 sampler
configurations, including point and linear spatial filtering, maximum
anisotropy two, maximum clamps at the last level, 1/64 and 1/4 above
it, and the largest finite float. The address patterns include repeat,
clamp to edge, mirror repeat, mirror once and all three Metal border
colors. The 128 positions per batch include out-of-range coordinates,
edges and texel transitions.

Compare all four component words exactly. A per-lane tag checks dispatch
coverage, view width and level count. Red alternates between zero and one
by absolute mip for an independent center check. Moving to the previous
mip must change that channel on every multilevel view. Guard bytes bound
the output. The six formats are RGBA8, RGBA8 sRGB, RGBA16Float,
RGBA32Float, BC1 and BC1 sRGB.

On the M3 Ultra, each process checked 801,792 lanes, including 6,264
independent center checks and 5,832 wrong-mip controls. All endpoint
pairs agreed and every control distinguished the previous level.
This covers physical views up to 15 levels. For a 16-level view the
upper request is already exactly 15. This compute experiment supplies
no game output or speed qualification.
