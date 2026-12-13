#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <algorithm>
#include <bit>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>

using Wide = unsigned __int128;
using Word = uint32_t;
using Half = uint16_t;
#include <vector>

constexpr Word side = 32, extent = side * side * side, count = 65536;
struct Vector {
    Word a[4];
};
struct Output {
    Vector exact, original, expanded, first, wide_first, wrong, echo;
    Vector points, shifted, coverage, fused, unchecked;
    Vector terms, both, special, support;
    Vector planeColor, hybridColor, planeSpecial, hybridSpecial, planeMask;
};
static_assert(sizeof(Output) == 21 * 16);
static void require(bool ok, const char *label, NSError *error = nil) {
    if (!ok) {
        fprintf(stderr, "%s: %s\n", label, error ? error.description.UTF8String : "check failed");
        exit(2);
    }
}

// Translate raw binary16 magnitudes into integer units of 2^-24.
static uint64_t units(Half h) {
    Word e = (h >> 10) & 31;
    return e ? (1024ull + (h & 1023)) << (e - 1) : h & 1023;
}
// The input generator never produces negative or nonfinite texels.
static Word widen(Half h) {
    require(h < 0x7c00, "finite nonnegative channel");
    return std::bit_cast<Word>(static_cast<float>(units(h)) * 0x1p-24f);
}

// Independent rational conversion. All nonzero finite results are normal
// binary32 numbers. Normalize and round using the complete remainder.
static Word rational(Wide num, Wide den) {
    require(num > 0 && den > 0, "nonzero fraction");
    int e = 0;
    while (num < den) {
        num *= 2;
        --e;
    }
    while (num >= den * 2) {
        den *= 2;
        ++e;
    }
    Wide m = num << 23;
    Word q = Word(m / den);
    Wide r = 2 * (m % den);
    if (r > den || (r == den && (q & 1)))
        ++q;
    return (Word(e + 126) << 23) + q;
}

// Per-tap integer weights, exact accumulation, one final binary32 rounding.
static Word oracle(const Half h[8][4], const Word w[8], int ch, uint64_t total) {
    Wide sum = 0;
    for (int j = 0; j < 8; ++j)
        sum += Wide(units(h[j][ch])) * w[j];
    return sum == 0 ? 0 : rational(sum, Wide(total) << 24);
}

static Word next(Word &r) {
    r ^= r << 13;
    r ^= r >> 17;
    return r ^= r << 5;
}

// Each finite R11G11B10 value widens exactly into the matching
// exponent and high mantissa bits of a signless binary16 magnitude.
static Half component(Word raw, int ch) {
    if (ch == 3)
        return 0x3c00;
    return ch == 2 ? Half((raw >> 22) << 5) : Half(((raw >> (ch * 11)) & 2047u) << 4);
}
static Word index(Word x, Word y, Word z) { return x + side * (y + side * z); }
static Vector expected(const Vector &in, const std::vector<Word> &storage) {
    Half h[8][4];
    Word weight[8], total = 0;
    for (int j = 0; j < 8; ++j) {
        Word p[3], w = 1;
        for (int k = 0; k < 3; ++k) {
            bool high = ((j >> k) & 1) != 0;
            p[k] = (in.a[k] >> 8) + high;
            Word f = in.a[k] & 255u;
            w *= high ? f : 256u - f;
        }
        auto raw = storage.at(index(p[0], p[1], p[2]));
        for (int c = 0; c < 4; ++c)
            h[j][c] = component(raw, c);
        weight[j] = w;
        total += w;
    }
    require(total == (1u << 24), "weights");
    Vector result;
    for (int c = 0; c < 4; ++c)
        result.a[c] = oracle(h, weight, c, total);
    return result;
}
// Shared exponent, small range, full exponent range and sparse extremes.
// All coordinates are dyadic and fit exactly in the normalized grid.
static void fill(int mode, std::vector<Word> &src, std::vector<Vector> &floats, Vector *input) {
    Word r = 0x1bb506dd;
    for (Word j = 0; j < extent; ++j) {
        Word raw = 0;
        for (int c = 0; c < 3; ++c) {
            const Word m = c == 2 ? 5 : 6;
            Word e = next(r) % 31, f = next(r) & ((1u << m) - 1u);
            if (mode == 0)
                e = 15;
            if (mode == 1)
                e = 10 + (e & 7u);
            if (mode == 3) {
                if ((j + c) % 6u == 0)
                    e = 30;
                else if ((j + c) % 4u == 0)
                    e = 15;
                else {
                    e = 0;
                    f &= 1;
                }
            }
            raw |= ((e << m) | f) << (11 * c);
        }
        src[j] = raw;
        for (int c = 0; c < 4; ++c)
            floats[j].a[c] = widen(component(raw, c));
    }
    for (Word j = 0; j < count; ++j) {
        for (int c = 0; c < 3; ++c) {
            Word base = next(r) % (side - 1);
            Word f = next(r) & 255;
            // Isolate 1D, 2D, 3D and exact centers with representable coordinates.
            if ((j & 3u) <= Word(c))
                f = 0;
            input[j].a[c] = base * 256u + f;
        }
        input[j].a[3] = j;
    }
}
// Both probes address the same eight representable red texels. The x
// fraction differs by a single grid step. An even numerator cancels one
// denominator bit, so a two-exponent spread just fits. With an odd numerator
// the unchecked interpolation instead misses by one binary32 unit.
static void boundary(std::vector<Word> &src, std::vector<Vector> &floats, Vector *input) {
    constexpr Word values[8] = {280, 194, 260, 81, 220, 364, 83, 212};
    for (Word j = 0; j < 8; ++j) {
        Word pos = index(j & 1u, (j >> 1) & 1u, j >> 2);
        Word raw = 0;
        while (raw < 31 * 64 && units(component(raw, 0)) != 16 * values[j])
            ++raw;
        require(raw < 31 * 64, "exact packed boundary texel");
        src[pos] = raw;
        for (int c = 0; c < 4; ++c)
            floats[pos].a[c] = widen(component(raw, c));
    }
    input[0] = {{6, 93, 121, UINT32_MAX}};
    input[1] = {{7, 93, 121, UINT32_MAX}};
}

struct Differences {
    uint64_t lanes = 0, packed = 0, wide = 0, narrowed = 0, different = 0;
    uint32_t maxPacked = 0, maxWide = 0;
    uint64_t taps = 0, missed = 0, shifted = 0;
};
static Word distance(Word x, Word y) { return std::max(x, y) - std::min(x, y); }
int main() {
    @autoreleasepool {
        NSError *error = nil;
        auto device = MTLCreateSystemDefaultDevice();
        require(device != nil, "device");
        auto queue = [device newCommandQueue];
        require(queue != nil, "queue");
        auto lib = [device newLibraryWithURL:[NSURL fileURLWithPath:@"macosx.metallib"]
                                       error:&error];
        require(lib != nil, "library", error);
        require([device supports32BitFloatFiltering], "float filtering unavailable");
        auto fn = [lib newFunctionWithName:@"test_volume"];
        require(fn != nil, "entry");
        auto pso = [device newComputePipelineStateWithFunction:fn error:&error];
        require(pso != nil, "pipeline", error);
        const size_t guard = 256;
        auto ib = [device newBufferWithLength:count * sizeof(Vector) + 2 * guard
                                      options:MTLResourceStorageModeShared];
        auto ob = [device newBufferWithLength:count * sizeof(Output) + 2 * guard
                                      options:MTLResourceStorageModeShared];
        require(ib && ob, "buffers");
        auto input = reinterpret_cast<Vector *>(static_cast<char *>(ib.contents) + guard);
        auto output = reinterpret_cast<Output *>(static_cast<char *>(ob.contents) + guard);
        auto desc = [MTLTextureDescriptor new];
        desc.textureType = MTLTextureType3D;
        desc.width = side;
        desc.height = side;
        desc.depth = side;
        desc.storageMode = MTLStorageModeShared;
        desc.usage = MTLTextureUsageShaderRead;
        desc.pixelFormat = MTLPixelFormatRG11B10Float;
        auto texture = [device newTextureWithDescriptor:desc];
        desc.pixelFormat = MTLPixelFormatRGBA32Float;
        auto wide = [device newTextureWithDescriptor:desc];
        require(texture != nil && wide != nil, "textures");
        std::vector<Word> src(extent);
        std::vector<Vector> floats(extent);
        printf("device=%s count=%u per distribution\n", device.name.UTF8String, count);
        uint64_t all = 0, bad = 0;
        for (int mode = 0; mode <= 4; ++mode)
            @autoreleasepool {
                memset(ib.contents, 0xe2, ib.length);
                memset(ob.contents, 0xe2, ob.length);
                fill(mode, src, floats, input);
                const bool probe = mode == 4;
                if (probe)
                    boundary(src, floats, input);
                Word active = probe ? 2u : count;
                std::vector<Vector> original(input, input + active);
                MTLRegion region = MTLRegionMake3D(0, 0, 0, side, side, side);
                [texture replaceRegion:region
                           mipmapLevel:0
                                 slice:0
                             withBytes:src.data()
                           bytesPerRow:side * 4
                         bytesPerImage:side * side * 4];
                [wide replaceRegion:region
                        mipmapLevel:0
                              slice:0
                          withBytes:floats.data()
                        bytesPerRow:side * 16
                      bytesPerImage:side * side * 16];
                auto cb = [queue commandBuffer];
                auto enc = [cb computeCommandEncoder];
                require(cb != nil && enc != nil, "encoder");
                [enc setComputePipelineState:pso];
                [enc setTexture:texture atIndex:0];
                [enc setTexture:wide atIndex:1];
                [enc setBuffer:ib offset:guard atIndex:0];
                [enc setBuffer:ob offset:guard atIndex:1];
                [enc dispatchThreads:MTLSizeMake(active, 1, 1)
                    threadsPerThreadgroup:MTLSizeMake(128, 1, 1)];
                [enc endEncoding];
                [cb commit];
                [cb waitUntilCompleted];
                require(cb.status == MTLCommandBufferStatusCompleted, "execution", cb.error);
                for (id<MTLBuffer> b in @[ ib, ob ]) {
                    auto p = static_cast<uint8_t *>(b.contents);
                    for (size_t j = 0; j < guard; ++j)
                        require(p[j] == 0xe2 && p[b.length - 1 - j] == 0xe2, "guard");
                }
                Differences err[4]{};
                for (Word i = 0; i < active; ++i) {
                    const auto &in = original[i];
                    const auto &got = output[i];
                    const auto &first = floats.at(index(in.a[0] >> 8, in.a[1] >> 8, in.a[2] >> 8));
                    require(!memcmp(&in, &got.echo, 16) && !memcmp(&input[i], &in, 16), "echo");
                    require(!memcmp(&first, &got.first, 16) && !memcmp(&first, &got.wide_first, 16),
                            "input precision");
                    auto want = expected(in, src);
                    require(!memcmp(&want, &got.terms, sizeof(want)), "aliased volume sample");
                    require(!memcmp(&want, &got.both, sizeof(want)), "aliased fused volume sample");
                    const Word axes = i % 8, tag = (i / 8) % 8;
                    require(!memcmp(&want, &got.planeColor, sizeof(want)), "XY plane sample");
                    require(!memcmp(&want, &got.hybridColor, sizeof(want)), "fused or XY plane sample");
                    Word tapMask = 0;
                    for (Word k = 0; k < 8; ++k) {
                        if ((axes & k) == k) tapMask |= 1u << k;
                    }
                    bool selected = ((tapMask >> tag) & 1u) != 0;
                    const Word taps = 1u << std::popcount(axes);
                    constexpr Word infBits = 0x7f800000u, quietNaN = 0x7fc00000u;
                    Vector special = {{infBits, selected ? quietNaN : infBits,
                                       selected ? std::bit_cast<Word>(1.0f / float(taps)) : 0u,
                                       0x3f800000u}};
                    Vector support = {{tapMask, taps, quietNaN, tag}};
                    require(!memcmp(&special, &got.special, sizeof(special)), "special tap result");
                    require(!memcmp(&support, &got.support, sizeof(support)), "tap mask or negative control");
                    Vector planeMask = {{tapMask, taps, tapMask, taps}};
                    require(!memcmp(&special, &got.planeSpecial, sizeof(special)), "XY plane special result");
                    require(!memcmp(&special, &got.hybridSpecial, sizeof(special)), "hybrid special result");
                    require(!memcmp(&planeMask, &got.planeMask, sizeof(planeMask)), "XY plane tap masks and counts");
                    require(!memcmp(&want, &got.fused, sizeof(want)), "fused volume sample");
                    if (memcmp(&want, &got.exact, sizeof(want))) {
                        if (bad++ < 3)
                            for (int ch = 0; ch < 4; ch++)
                                if (want.a[ch] != got.exact.a[ch])
                                    fprintf(stderr,
                                            "control mismatch mode %d case %u channel %d %08x vs "
                                            "%08x\n",
                                            mode, i, ch, got.exact.a[ch], want.a[ch]);
                    }
                    require(got.original.a[3] == want.a[3] && got.expanded.a[3] == want.a[3],
                            "alpha");
                    auto &e = err[i & 3u];
                    Word mask = 1, visits = 1;
                    for (int axis = 0; axis < 3; ++axis) {
                        if ((in.a[axis] & 255u) != 0) {
                            mask |= mask << (1u << axis);
                            visits *= 2;
                        }
                    }
                    require(got.coverage.a[0] == mask && got.coverage.a[1] == visits &&
                                got.coverage.a[2] == i && got.coverage.a[3] == ~i,
                            "point sample footprint");
                    e.taps += visits;
                    e.missed += memcmp(&got.points, &want, sizeof(want)) != 0;
                    const auto &neighbor = floats.at(index((in.a[0] >> 8) + 1, in.a[1] >> 8, in.a[2] >> 8));
                    require(!memcmp(&got.shifted, &neighbor, sizeof(neighbor)), "point sample offset");
                    e.shifted += memcmp(&got.shifted, &first, sizeof(first)) != 0;
                    if (probe) {
                        require(!memcmp(&got.points, &want, sizeof(want)), "boundary point samples");
                        if (i == 0) {
                            require(!memcmp(&got.unchecked, &want, sizeof(want)), "last exact spread");
                        } else {
                            require(want.a[0] == 0x39605943 && got.unchecked.a[0] == 0x39605942,
                                    "insensitive volume exponent control");
                            printf("boundary cases=2 exact=%08x unchecked=%08x\n", want.a[0],
                                   got.unchecked.a[0]);
                        }
                        continue;
                    }
                    for (int c = 0; c < 3; ++c) {
                        Word a = got.original.a[c], b = got.expanded.a[c], v = want.a[c];
                        if ((!e.packed && a != v) || (!e.wide && b != v)) {
                            printf("example mode=%d axes=%u case=%u channel=%d expected=%08x "
                                   "packed=%08x expanded=%08x\n",
                                   mode, i & 3u, i, c, v, a, b);
                        }
                        ++e.lanes;
                        e.packed += a != v;
                        e.wide += b != v;
                        e.different += a != b;
                        e.narrowed += got.wrong.a[c] != v;
                        e.maxPacked = std::max(e.maxPacked, distance(a, v));
                        e.maxWide = std::max(e.maxWide, distance(b, v));
                    }
                    ++all;
                }
                if (probe) {
                    auto *p = reinterpret_cast<const uint8_t *>(output + active);
                    auto *end = reinterpret_cast<const uint8_t *>(output + count);
                    require(std::all_of(p, end, [](uint8_t x) { return x == 0xe2; }), "probe guard");
                    continue;
                }
                for (int d = 0; d < 4; ++d) {
                    const Differences &e = err[d];
                    printf("mode=%d axes=%d lanes=%llu packed=%llu expanded=%llu between=%llu "
                           "narrowed=%llu maxPacked=%u maxWide=%u\n",
                           mode, d, e.lanes, e.packed, e.wide, e.different, e.narrowed, e.maxPacked,
                           e.maxWide);
                    printf("points mode=%d axes=%d visits=%llu missed=%llu shifted=%llu\n",
                           mode, d, e.taps, e.missed, e.shifted);
                    require(!e.missed && e.shifted, "point sample agreement and sensitivity");
                    require(e.lanes == 3u * (count / 4), "coverage");
                    if (!d)
                        require(!e.packed && !e.wide && !e.narrowed, "texel centers");
                    else
                        require(e.narrowed != 0, "insensitive control");
                }
            }
        printf("cases=%llu strict_errors=%llu\n", all, bad);
        require(all == 4ull * count && bad == 0, "software agreement");
    }
}
