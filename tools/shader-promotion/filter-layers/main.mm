#import <Foundation/Foundation.h>
#import <Metal/Metal.h>

#include <algorithm>
#include <array>
#include <bit>
#include <vector>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>

using Word = uint32_t;

struct Vector {
    Word v[4];
};
struct Observation {
    Vector lower, upper, result;
};
struct Pair {
    Observation array_view, volume_view;
};
static_assert(sizeof(Vector) == 16 && sizeof(Observation) == 48 && sizeof(Pair) == 96);

static void require(bool ok, const char *description, NSError *error = nil) {
    if (!ok) {
        fprintf(stderr, "%s (%s)\n", description, error ? error.description.UTF8String : "failed");
        exit(2);
    }
}

constexpr unsigned count = 131072;
using Units = std::array<uint64_t, 3>;

// The common unit is 2^-20, the least 11-bit unsigned floating-point
// subnormal. Blue has one fewer fraction bit. No infinities or NaNs.
static uint64_t units(Word packed, unsigned c) {
    unsigned bits = c == 2 ? 5 : 6;
    Word field = packed >> (c * 11);
    Word exponent = (field >> bits) & 31;
    Word mantissa = field & ((1u << bits) - 1);
    require(exponent < 31, "finite input");
    if (exponent) mantissa |= 1u << bits;
    return uint64_t(mantissa) << (std::max(1u, exponent) - 1 + 6 - bits);
}

// Correctly round n / 2^44, once. All positive results are normal.
static Word round_sum(uint64_t n) {
    if (!n) return 0;
    int e = 63 - std::countl_zero(n);
    int drop = e - 23;
    uint64_t significand;
    if (drop <= 0) {
        significand = n << -drop;
    } else {
        significand = n >> drop;
        uint64_t half = 1ull << (drop - 1);
        uint64_t remainder = n & (2 * half - 1);
        significand += remainder > half || (remainder == half && (significand & 1));
    }
    // Adding the low bits propagates the rounding carry into the exponent.
    return Word((127 + e - 44) << 23) + Word(significand - (1u << 23));
}

static Word bits(float value) {
    return std::bit_cast<Word>(value);
}

struct Pixel {
    Units rgb{};
    unsigned bound{};
    bool poison{};
};

struct Grid {
    unsigned w, h, depth;
    std::vector<Pixel> pixels;
    std::vector<Vector> expanded, requests;

    Pixel &at(unsigned x, unsigned y, unsigned z) {
        size_t column = std::min(x, w - 1), row = std::min(y, h - 1);
        return pixels[column + w * (row + h * z)];
    }

    Grid(unsigned width, unsigned height, unsigned slices) :
        w(width), h(height), depth(slices), pixels(w * h * depth),
        expanded(pixels.size()), requests(count) {
        Word seed = 0xab05e871;
        auto next = [&] {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            return seed;
        };
        for (unsigned z = 0; z < depth; ++z) {
            for (unsigned y = 0; y < h; ++y) {
                for (unsigned x = 0; x < w; ++x) {
                    auto &p = at(x, y, z);
                    // Exponent bands, zeros, subnormals and widely separated endpoints.
                    unsigned band = (x / 8 + y / 8 + z / 4) % 8;
                    Word packed = 0;
                    for (unsigned j = 0; j < 3; ++j) {
                        unsigned n = j == 2 ? 5 : 6;
                        Word code = next() % (31u << n);
                        if (band < 5) code = ((12u + next() % (band + 1)) << n) | (code & ((1u << n) - 1));
                        if (band == 5) code = (next() & 1) ? 0 : (code & ((1u << n) - 1));
                        if (band == 6) code = x % 2 ? 1u : 15u << n;
                        packed |= code << (11 * j);
                    }
                    p.poison = next() % 313 == 0;
                    for (unsigned j = 0; j < 3; ++j) p.rgb[j] = p.poison ? 0 : units(packed, j);
                }
            }
        }

        // Isolate the final subtraction. For 32 and 2^-20, b - a is a
        // halfway case. At z = 255/256 a rounded delta loses the small
        // contribution even though both XY planes are represented exactly.
        require(w >= 3 && h >= 3 && depth >= 2, "witness extent");
        for (unsigned z = 0; z < 2; ++z) {
            for (unsigned y = 0; y < 3; ++y) {
                for (unsigned x = 0; x < 3; ++x) {
                    auto &p = at(x, y, z);
                    p.poison = false;
                    p.rgb = {units(z ? 1u : (20u << 6), 0), 0, 0};
                }
            }
        }

        // Give each incident texel an upper bound for every cell touching it.
        // Averaging those bounds can overestimate the current requirement.
        for (unsigned z = 0; z < depth; ++z) {
            for (unsigned y = 0; y < h; ++y) {
                for (unsigned x = 0; x < w; ++x) {
                    Pixel *cell[] = {&at(x, y, z), &at(x+1, y, z), &at(x, y+1, z), &at(x+1, y+1, z)};
                    unsigned need = 0;
                    for (unsigned j = 0; j < 3; ++j) {
                        uint64_t mask = 0;
                        for (auto p : cell) {
                            if (p->poison) need = 31;
                            mask |= p->rgb[j];
                        }
                        if (mask) {
                            int span = int(std::bit_width(mask)) - std::countr_zero(mask);
                            need = std::max(need, unsigned(std::max(0, span - 8)));
                        }
                    }
                    for (auto p : cell) p->bound = std::max(p->bound, need);
                }
            }
        }
        for (size_t i = 0; i < pixels.size(); ++i) {
            const auto &p = pixels[i];
            for (unsigned c = 0; c < 3; ++c) expanded[i].v[c] = bits(std::ldexp(float(p.rgb[c]), -20));
            expanded[i].v[3] = bits(float(p.bound));
        }
        for (Word i = 0; i < count; ++i) {
            auto &v = requests[i].v;
            v[0] = i % 61 == 0 ? w - 1 : next() % w;
            v[1] = i % 43 == 0 ? h - 1 : next() % h;
            v[2] = i % depth;
            v[3] = next() & 0xffffff;
            if (i % 7 == 0) v[3] &= ~255u;
            if (i % 11 == 0) v[3] &= ~(255u << 8);
            if (i % 13 == 0) v[3] &= ~(255u << 16);
        }
        requests[0] = {1, 1, 0, 255u << 16};
    }

    struct Plane {
        Units total{};
        unsigned alpha{};
        bool poison{};

        Word rgb(unsigned c) const { return round_sum(total[c] << 8); }
    };

    Plane plane(const Word (&v)[4], unsigned z) {
        Plane p;
        Word x = v[3] & 255, y = (v[3] >> 8) & 255;
        for (unsigned j = 0; j < 4; ++j) {
            Word weight = (j & 1 ? x : 256-x) * (j & 2 ? y : 256-y);
            if (!weight) continue;
            const auto &texel = at(v[0] + j % 2, v[1] + j / 2, z);
            for (unsigned c = 0; c < 3; ++c) p.total[c] += texel.rgb[c] * weight;
            p.alpha += texel.bound * weight;
            p.poison |= texel.poison;
        }
        return p;
    }
};

// Check the two returned planes independently of the final result. In
// particular a cancellation in Z must not hide a bad hardware interpolation.
struct Stats {
    unsigned accepted{}, rejected{}, missed_delta{}, admitted_bad{}, bypass_bad{};
    unsigned xy{}, xy_bad{}, alpha_bad{}, poison{}, poison_bad{}, exp_bad{}, unguarded{};
    unsigned delta_bad{}, bypass_delta{};
    unsigned first_bad = count;

    bool passed() const {
        return !xy_bad && !alpha_bad && !exp_bad && !delta_bad && !poison_bad && !admitted_bad;
    }
    void add(unsigned i, Grid &grid, const Observation &o) {
        auto &p = grid.requests[i].v;
        unsigned x = p[3] & 255, y = (p[3] >> 8) & 255, z = (p[3] >> 16) & 255;
        unsigned q = std::countr_zero(x | 256u) + std::countr_zero(y | 256u);
        unsigned next = z ? std::min(p[2] + 1, grid.depth - 1) : p[2];
        auto a = grid.plane(p, p[2]);
        auto b = grid.plane(p, next);
        unsigned flags = o.result.v[3];
        require(flags < 8, "observation flags");
        bool ok = (flags & 3) == 3;
        bool exact = flags == 7;
        bool has_poison = a.poison || b.poison;
        unsigned reference = (a.alpha < ((q+1) << 16)) | ((b.alpha < ((q+1) << 16)) << 1);
        bool wrong_alpha = o.lower.v[3] != bits(float(a.alpha) * 0x1p-16f) ||
                           o.upper.v[3] != bits(float(b.alpha) * 0x1p-16f);
        bool wrong_plane = false, wrong_color = false, delta_exact = true;
        for (unsigned c = 0; c < 3; ++c) {
            auto value = a.total[c] * (256-z) + b.total[c] * z;
            wrong_plane |= ((reference & 1) && a.rgb(c) != o.lower.v[c]) ||
                           ((reference & 2) && b.rgb(c) != o.upper.v[c]);
            // For two admitted planes the unsigned integer totals times
            // 2^-36 are exact. Test representability without float arithmetic.
            auto d = std::max(a.total[c], b.total[c]) - std::min(a.total[c], b.total[c]);
            delta_exact &= !d || std::bit_width(d) <= 24 + std::countr_zero(d);
            wrong_color |= round_sum(value) != o.result.v[c];
        }
        xy += ok;
        xy_bad += wrong_plane;
        delta_bad += reference == 3 && bool(flags & 4) != delta_exact;
        bypass_delta += !has_poison && ok && !exact && wrong_color;
        alpha_bad += wrong_alpha;
        exp_bad += (flags & 3) != reference;
        poison += has_poison;
        poison_bad += ((flags & 1) && a.poison) || ((flags & 2) && b.poison);
        accepted += exact;
        rejected += !exact;
        missed_delta += ok && !exact;
        admitted_bad += exact && wrong_color;
        unguarded += !has_poison && wrong_color;
        bypass_bad += !has_poison && (flags & 4) && !ok && wrong_color;
        if (!passed()) first_bad = std::min(first_bad, i);
        if (i == 0) require(flags == 3 && !delta_exact && wrong_color, "rounded delta witness");
    }

    void report(const char *route, const Grid &g) const {
        printf("route=%s extent=%ux%ux%u calls=%u xy=%u xy-differences=%u "
               "alpha-differences=%u flag-differences=%u poison=%u poison-accepted=%u "
               "admitted=%u rejected=%u difference-rejected=%u color-differences=%u "
               "delta-flag-differences=%u without-delta-differences=%u "
               "without-alpha-differences=%u unguarded-differences=%u first=%u\n",
               route, g.w, g.h, g.depth, count, xy, xy_bad, alpha_bad, exp_bad, poison, poison_bad,
               accepted, rejected, missed_delta, admitted_bad, delta_bad, bypass_delta, bypass_bad,
               unguarded, first_bad);
        require(passed() && first_bad == count, "exact projection, decision and final color");
        require(accepted && rejected && accepted + rejected == count, "both branches exercised");
        require(poison && missed_delta && bypass_delta && bypass_bad, "negative controls exercised");
    }
};

static void run(bool validate) {
    NSError *error = nil;
    auto device = MTLCreateSystemDefaultDevice();
    require(device != nil, "Metal device");
    printf("device=%s\n", device.name.UTF8String);
    auto queue = [device newCommandQueue];
    auto url = [NSURL fileURLWithPath:@"macosx.metallib"];
    auto library = [device newLibraryWithURL:url error:&error];
    require(queue && library, "queue and library", error);
    auto desc = [MTLComputePipelineDescriptor new];
    desc.computeFunction = [library newFunctionWithName:@"filter_planes"];
    require(desc.computeFunction != nil, "filter_planes");
    auto validation = validate ? MTLShaderValidationEnabled : MTLShaderValidationDisabled;
    desc.shaderValidation = validation;
    auto pipeline = [device newComputePipelineStateWithDescriptor:desc
                                                         options:MTLPipelineOptionNone
                                                      reflection:nil error:&error];
    require(pipeline && pipeline.shaderValidation == validation, "pipeline validation mode", error);
    require(pipeline.maxTotalThreadsPerThreadgroup >= 64, "threadgroup size");

    require(device.supports32BitFloatFiltering, "32-bit float filtering required for paired experiment");
    auto test = [&](unsigned w, unsigned h, unsigned depth, const char *name) {
        Grid grid(w, h, depth);
        auto input = [device newBufferWithBytes:grid.requests.data() length:count * sizeof(Vector)
                                       options:MTLResourceStorageModeShared];
        auto output = [device newBufferWithLength:count * sizeof(Pair) options:MTLResourceStorageModeShared];
        require(input && output, "buffers");
        auto allocate = [&](bool array) {
            auto d = [MTLTextureDescriptor new];
            d.pixelFormat = MTLPixelFormatRGBA32Float;
            d.textureType = array ? MTLTextureType2DArray : MTLTextureType3D;
            d.width = w;
            d.height = h;
            d.depth = array ? 1 : depth;
            d.arrayLength = array ? depth : 1;
            d.storageMode = MTLStorageModeShared;
            d.usage = MTLTextureUsageShaderRead;
            auto texture = [device newTextureWithDescriptor:d];
            require(texture && texture.pixelFormat == d.pixelFormat, "texture creation");
            for (unsigned i = 0; i < d.arrayLength; ++i) {
                auto data = grid.expanded.data() + i * w * h;
                [texture replaceRegion:MTLRegionMake3D(0, 0, 0, w, h, d.depth) mipmapLevel:0
                                 slice:i withBytes:data bytesPerRow:w * sizeof(Vector)
                         bytesPerImage:w * h * sizeof(Vector)];
            }
            return texture;
        };
        auto layers = allocate(true);
        auto volume = allocate(false);
        memset(output.contents, 0xee, output.length);
        auto command = [queue commandBuffer];
        auto encoder = [command computeCommandEncoder];
        require(command && encoder, "command encoder");
        [encoder setComputePipelineState:pipeline];
        [encoder setTexture:layers atIndex:0];
        [encoder setTexture:volume atIndex:1];
        [encoder setBuffer:input offset:0 atIndex:0];
        [encoder setBuffer:output offset:0 atIndex:1];
        [encoder dispatchThreads:MTLSizeMake(count, 1, 1) threadsPerThreadgroup:MTLSizeMake(64, 1, 1)];
        [encoder endEncoding];
        [command commit];
        [command waitUntilCompleted];
        require(command.status == MTLCommandBufferStatusCompleted, "execution", command.error);

        auto rows = static_cast<const Pair *>(output.contents);
        auto file = fopen(name, "wbx");
        require(file && fwrite(rows, sizeof(Pair), count, file) == count && !fclose(file), "readback file");
        Stats array_view, volume_view;
        for (unsigned i = 0; i < count; ++i) {
            array_view.add(i, grid, rows[i].array_view);
            volume_view.add(i, grid, rows[i].volume_view);
        }
        // Mutate copies only. Corruptions of a plane, its certificate, the
        // admission bit and the final output must fail independently.
        unsigned selected = 1;
        while (selected < count && rows[selected].array_view.result.v[3] != 7) ++selected;
        require(selected < count, "accepted witness");
        for (unsigned fault = 0; fault < 4; ++fault) {
            auto bad = rows[selected].array_view;
            if (fault == 0) bad.lower.v[0] ^= 1;
            if (fault == 1) bad.upper.v[3] ^= 1;
            if (fault == 2) bad.result.v[3] ^= 4;
            if (fault == 3) bad.result.v[0] ^= 1;
            Stats test;
            test.add(selected, grid, bad);
            require(!test.passed() && test.first_bad == selected, "mutation was not detected");
        }
        array_view.report("array", grid);
        volume_view.report("volume", grid);
    };
    @autoreleasepool { test(64, 64, 80, "slices.raw"); }
    @autoreleasepool { test(63, 61, 79, "odd.raw"); }
    @autoreleasepool { test(512, 512, 3, "wide.raw"); }
    printf("complete\n");
}

int main(int argc, char **argv) {
    require(argc == 2 && (!strcmp(argv[1], "0") || !strcmp(argv[1], "1")), "validation mode");
    @autoreleasepool {
        run(argv[1][0] == '1');
    }
}
