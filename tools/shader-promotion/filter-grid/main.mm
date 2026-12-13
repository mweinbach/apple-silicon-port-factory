#import <Foundation/Foundation.h>
#import <Metal/Metal.h>

#include <algorithm>
#include <bit>
#include <array>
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
struct Result {
    Vector point, nearest, center, line, plane, volume, neighbor;
};
static_assert(sizeof(Vector) == 16 && sizeof(Result) == 112);

static void require(bool ok, const char *description, NSError *error = nil) {
    if (!ok) {
        fprintf(stderr, "%s (%s)\n", description, error ? error.description.UTF8String : "failed");
        exit(2);
    }
}

constexpr unsigned edge = 64;
constexpr unsigned count = edge * edge * edge;
constexpr Word one = 0x3f800000;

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

static size_t index_of(unsigned cell, unsigned k) {
    size_t x = cell % 32 * 2 + k % 2;
    size_t y = cell / 32 % 32 * 2 + k / 2 % 2;
    size_t z = cell / 1024 * 2 + k / 4;
    return x + edge * (y + edge * z);
}

struct Cases {
    std::vector<Word> packed;
    std::vector<Vector> expanded;
    std::vector<Vector> weights;
    std::vector<std::array<Vector, 3>> expected;

    Cases() : packed(count), expanded(count), weights(count), expected(count) {
        Word random = 0x4e7192b1;
        auto next = [&] {
            random ^= random << 13;
            random ^= random >> 17;
            random ^= random << 5;
            return random;
        };
        for (unsigned i = 0; i < count; ++i) {
            Word pixel = 0;
            unsigned cell = i / 8;
            for (unsigned c = 0; c < 3; ++c) {
                unsigned bits = c == 2 ? 5 : 6;
                Word field = next() % (31u << bits);
                switch (cell % 4) {
                    case 0: field = i & 1 ? 1 : 15u << bits; break;
                    case 1: field = (15u << bits) + (next() & ((1u << bits) - 1)); break;
                    case 2: field = next() & ((1u << bits) - 1); break;
                }
                pixel |= field << (11 * c);
            }
            size_t offset = index_of(cell, i % 8);
            packed[offset] = pixel;
            Vector wide{{0, 0, 0, one}};
            for (unsigned c = 0; c < 3; ++c) {
                float value = std::ldexp(float(units(pixel, c)), -20);
                wide.v[c] = std::bit_cast<Word>(value);
            }
            expanded[offset] = wide;
            // Each class sees all 255 nonzero fractions on each axis.
            Word j = i / 32 * 8 + i % 8;
            weights[i] = {{1 + j % 255, 1 + (j * 73 + 27) % 255, 1 + (j * 31 + 97) % 255, 0}};
        }
        for (unsigned i = 0; i < count; ++i) {
            for (unsigned axes = 1; axes <= 3; ++axes) {
                uint64_t sum[3]{}, total = 0;
                for (unsigned k = 0; k < 8; ++k) {
                    uint64_t weight = 1;
                    for (unsigned axis = 0; axis < 3; ++axis) {
                        Word f = axis < axes ? weights[i].v[axis] : 0;
                        weight *= (k >> axis) & 1 ? f : 256 - f;
                    }
                    Word pixel = packed[index_of(i / 8, k)];
                    total += weight;
                    for (unsigned c = 0; c < 3; ++c) sum[c] += weight * units(pixel, c);
                }
                require(total == (1u << 24), "weight normalization");
                Vector &out = expected[i][axes - 1];
                for (unsigned c = 0; c < 3; ++c) out.v[c] = round_sum(sum[c]);
                out.v[3] = one;
            }
        }
        // The first class has two distinct red values, 1 and 2^-20.
        require(weights[15 * 32 + 7].v[0] == 128, "midpoint index");
        require(expected[15 * 32 + 7][0].v[0] == 0x3f000008, "midpoint bits");
    }
};

struct ErrorCount {
    size_t different = 0;
    Word maximum = 0;
    unsigned first = 0, channel = 0;
    Word actual = 0, exact = 0;

    void compare(unsigned i, const Vector &got, const Vector &wanted) {
        require(got.v[3] == one, "alpha");
        for (unsigned c = 0; c < 3; ++c) {
            Word g = got.v[c], w = wanted.v[c];
            if (g == w) continue;
            if (!different++) {
                first = i;
                channel = c;
                actual = g;
                exact = w;
            }
            maximum = std::max(maximum, g < w ? w - g : g - w);
        }
    }

    void report(const char *format, const char *kind, unsigned samples) const {
        printf("%s %s channels=%u different=%zu max_bit_distance=%u",
               format, kind, 3 * samples, different, maximum);
        if (different) {
            printf(" first=%u/%u got=%08x expected=%08x", first, channel, actual, exact);
        }
        printf("\n");
    }
};

// Keep the original sweep intact. This smaller second grid asks whether
// metadata alone can certify a linear sample, and whether reading seven
// texels as well would recover the missing contribution.
struct Challenges {
    static constexpr unsigned edges = 3 * 255;
    static constexpr unsigned triples = 8 * 255;
    static constexpr unsigned n = (edges + 3 * triples) * 8;
    static_assert(n <= count);
    std::vector<Word> pixels = std::vector<Word>(count);
    std::vector<Vector> weights = std::vector<Vector>(n);
    std::vector<Word> exact = std::vector<Word>(n);

    // Broadcast an exact power of two. Decode back into common units
    // independently, including the cases where B is subnormal.
    static Word power(int exponent) {
        require(exponent >= -19 && exponent <= 5, "packed power range");
        Word pixel = 0;
        for (unsigned c = 0; c < 3; ++c) {
            int bits = c == 2 ? 5 : 6;
            Word field = exponent < -14 ? 1u << (bits + 14 + exponent)
                                        : Word(exponent + 15) << bits;
            pixel |= field << (11 * c);
            require(units(pixel, c) == 1u << (exponent + 20), "packed power round trip");
        }
        return pixel;
    }

    Challenges() {
        // The other coordinates vary independently of the data. Use
        // one axis, two axes, three axes and both sides of the midpoint.
        constexpr Word pairs[8][2] = {{0,0}, {0,1}, {1,0}, {1,1},
                                      {127,128}, {128,129}, {1,255}, {255,1}};
        for (unsigned cell = 0; cell < edges; ++cell) {
            unsigned axis = cell / 255;
            unsigned f = 1 + cell % 255, k = std::min(f, 256 - f);
            for (unsigned j = 0; j < 8; ++j) {
                bool high = (j >> axis) & 1;
                pixels[index_of(cell, j)] = power(high == (f > 128) ? 0 : -14);
                unsigned i = 8 * cell + j;
                weights[i].v[axis] = f;
                weights[i].v[(axis + 1) % 3] = pairs[j][0];
                weights[i].v[(axis + 2) % 3] = pairs[j][1];
                // 1 - k/256 + k/2^22 lies between 1/2 and 1.
                exact[i] = one - k * (65536 - 4);
                require((exact[i] & 8191) != 0, "cannot be binary16");
            }
        }
        for (unsigned t = 0; t < triples; ++t) {
            unsigned omitted = t / 255;
            unsigned f = t % 255;
            Vector q{{1 + f, 1 + (73 * f) % 255, 1 + (31 * f) % 255, 0}};
            Word weight = 1;
            for (unsigned a = 0; a < 3; ++a) {
                Word local = q.v[a];
                if (!((omitted >> a) & 1)) q.v[a] = 256 - local;
                weight *= local;
            }
            // w = weight / 2^24. Choose s with 2^-20 <= w*s < 2^-19.
            int exponent = 4 - int(std::bit_width(weight) - 1);
            for (unsigned variant = 0; variant < 3; ++variant) {
                unsigned cell = edges + t * 3 + variant;
                Word hidden = variant ? power(exponent + int(variant) - 1) : 0;
                for (unsigned j = 0; j < 8; ++j) {
                    pixels[index_of(cell, j)] = j == omitted ? hidden : power(0);
                    weights[8 * cell + j] = q;
                }
            }
        }
        for (unsigned i = 0; i < n; ++i) {
            uint64_t sum = 0;
            for (unsigned j = 0; j < 8; ++j) {
                uint64_t w = 1;
                for (unsigned a = 0; a < 3; ++a) {
                    Word f = weights[i].v[a];
                    w *= ((j >> a) & 1) ? f : 256 - f;
                }
                sum += w * units(pixels[index_of(i / 8, j)], 0);
            }
            if (i < edges * 8) require(exact[i] == round_sum(sum), "axis oracle");
            exact[i] = round_sum(sum);
        }
    }

    void check(const Result *r) const {
        unsigned wrong[3]{}, half[3]{}, distinct[3]{}, collisions[8]{};
        for (unsigned i = 0; i < n; ++i) {
            size_t cell = i / 8;
            Word packed = pixels[index_of(cell, i%8)];
            const auto &v = r[i].volume;
            require(v.v[3] == one, "sample alpha");
            bool mismatch = false, representable = true;
            for (unsigned c = 0; c < 3; ++c) {
                Word point = round_sum(units(packed, c) << 24);
                require(r[i].point.v[c] == point && r[i].nearest.v[c] == point,
                        "witness point transport");
                require(v.v[c] >= 0x3b800000 && v.v[c] <= 0x40000000, "finite witness sample");
                mismatch |= v.v[c] != exact[i];
                representable &= (v.v[c] & 8191) == 0;
            }
            if (cell < edges) {
                unsigned axis = cell / 255;
                wrong[axis] += mismatch;
                half[axis] += representable;
                if (i % 8 == 0) distinct[axis] += mismatch;
            } else {
                require(!memcmp(&v, &r[cell * 8].volume, sizeof(v)), "repeated sample");
            }
        }
        for (unsigned a = 0; a < 3; ++a) {
            printf("fraction-axis=%u cases=2040 wrong-rgb=%u binary16-rgb=%u line-wrong=%u/255\n",
                   a, wrong[a], half[a], distinct[a]);
        }
        for (unsigned t = 0; t < triples; ++t) {
            unsigned start = (edges + 3*t)*8;
            require(exact[start] < exact[start+8] && exact[start+8] < exact[start+16],
                    "three distinct reference results");
            bool same = false;
            for (unsigned i = 0; i < 3; ++i) {
                for (unsigned j = 0; j < i; ++j) {
                    same |= !memcmp(&r[start+8*i].volume, &r[start+8*j].volume, sizeof(Vector));
                }
            }
            collisions[t/255] += same;
        }
        for (unsigned j = 0; j < 8; ++j)
            printf("omitted=%u triples=255 indistinguishable-rgb=%u\n", j, collisions[j]);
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
    desc.computeFunction = [library newFunctionWithName:@"filter_grid"];
    require(desc.computeFunction != nil, "filter_grid");
    auto validation = validate ? MTLShaderValidationEnabled : MTLShaderValidationDisabled;
    desc.shaderValidation = validation;
    auto pipeline = [device newComputePipelineStateWithDescriptor:desc
                                                         options:MTLPipelineOptionNone
                                                      reflection:nil error:&error];
    require(pipeline && pipeline.shaderValidation == validation, "pipeline validation mode", error);
    require(pipeline.maxTotalThreadsPerThreadgroup >= 64, "threadgroup size");

    require(device.supports32BitFloatFiltering, "32-bit float filtering required for paired experiment");
    const Cases cases;
    auto input = [device newBufferWithBytes:cases.weights.data() length:count * sizeof(Vector)
                                   options:MTLResourceStorageModeShared];
    auto output = [device newBufferWithLength:count * sizeof(Result) options:MTLResourceStorageModeShared];
    require(input && output, "buffers");
    auto dispatch = [&](const char *name, MTLPixelFormat format, const void *pixels, size_t pixel_size, unsigned size) {
        require(size <= count, "dispatch bounds");
        auto d = [MTLTextureDescriptor new];
        d.pixelFormat = format;
        d.textureType = MTLTextureType3D;
        d.width = d.height = d.depth = edge;
        d.storageMode = MTLStorageModeShared;
        d.usage = MTLTextureUsageShaderRead;
        auto texture = [device newTextureWithDescriptor:d];
        require(texture && texture.pixelFormat == format, "3D texture");
        [texture replaceRegion:MTLRegionMake3D(0, 0, 0, edge, edge, edge) mipmapLevel:0 slice:0
                     withBytes:pixels bytesPerRow:edge * pixel_size bytesPerImage:edge * edge * pixel_size];
        memset(output.contents, 0xee, output.length);
        auto command = [queue commandBuffer];
        auto encoder = [command computeCommandEncoder];
        require(command && encoder, "command encoder");
        [encoder setComputePipelineState:pipeline];
        [encoder setTexture:texture atIndex:0];
        [encoder setBuffer:input offset:0 atIndex:0];
        [encoder setBuffer:output offset:0 atIndex:1];
        [encoder dispatchThreads:MTLSizeMake(size, 1, 1) threadsPerThreadgroup:MTLSizeMake(64, 1, 1)];
        [encoder endEncoding];
        [command commit];
        [command waitUntilCompleted];
        require(command.status == MTLCommandBufferStatusCompleted, "execution", command.error);

        auto rows = static_cast<const Result *>(output.contents);
        auto file = fopen(name, "wbx");
        require(file && fwrite(rows, sizeof(Result), size, file) == size && !fclose(file), "readback file");
        return rows;
    };
    auto test = [&](const char *name, MTLPixelFormat format, const void *pixels, size_t pixel_size) {
        auto rows = dispatch(name, format, pixels, pixel_size, count);
        ErrorCount reads, nearest, center, adjacent, wrong;
        ErrorCount filters[3][4]{};
        for (unsigned i = 0; i < count; ++i) {
            const Result &r = rows[i];
            const auto &point = cases.expanded[index_of(i / 8, i % 8)];
            reads.compare(i, r.point, point);
            nearest.compare(i, r.nearest, point);
            center.compare(i, r.center, point);
            adjacent.compare(i, r.neighbor, cases.expanded[index_of(i / 8, (i % 8) ^ 1)]);
            wrong.compare(i, r.neighbor, point);
            unsigned profile = (i / 8) % 4;
            filters[0][profile].compare(i, r.line, cases.expected[i][0]);
            filters[1][profile].compare(i, r.plane, cases.expected[i][1]);
            filters[2][profile].compare(i, r.volume, cases.expected[i][2]);
        }
        reads.report(name, "read", count);
        nearest.report(name, "point", count);
        center.report(name, "center", count);
        adjacent.report(name, "adjacent", count);
        wrong.report(name, "wrong-address", count);
        const char *kind[] = {"midrange", "near-one", "subnormal", "finite"};
        for (unsigned a = 0; a < 3; ++a) {
            for (unsigned k = 0; k < 4; ++k) {
                printf("axes=%u ", a + 1);
                filters[a][k].report(name, kind[k], count / 4);
            }
        }
        printf("%s midpoint=%08x expected=3f000008\n", name, rows[15 * 32 + 7].line.v[0]);
        require(!reads.different && !nearest.different && !adjacent.different, "exact point transport");
        require(wrong.different >= (count / 4) * 3, "wrong-address sensitivity");
    };
    test("rg11b10.raw", MTLPixelFormatRG11B10Float, cases.packed.data(), sizeof(Word));
    test("rgba32.raw", MTLPixelFormatRGBA32Float, cases.expanded.data(), sizeof(Vector));
    const Challenges challenges;
    memcpy(input.contents, challenges.weights.data(), Challenges::n * sizeof(Vector));
    auto rows = dispatch("witness.raw", MTLPixelFormatRG11B10Float, challenges.pixels.data(),
                         sizeof(Word), Challenges::n);
    challenges.check(rows);
    printf("complete\n");
}

int main(int argc, char **argv) {
    require(argc == 2 && (!strcmp(argv[1], "0") || !strcmp(argv[1], "1")), "validation mode");
    @autoreleasepool {
        run(argv[1][0] == '1');
    }
}
