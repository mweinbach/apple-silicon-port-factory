#import <Foundation/Foundation.h>
#import <Metal/Metal.h>

#include <algorithm>
#include <bit>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>

using Word = uint32_t;
using Wide = unsigned __int128;

struct Vector {
    Word lane[4];
};
struct Input {
    Vector lo, hi, largest;
};
struct Output {
    Vector plane, volume, corner;
    Vector folded_plane, folded_volume, folded_corner;
    Vector truncated_plane, truncated_corner;
};
static_assert(sizeof(Input) == 48 && sizeof(Output) == 128);

static void require(bool ok, const char *description, NSError *error = nil) {
    if (!ok) {
        fprintf(stderr, "%s (%s)\n", description, error ? error.description.UTF8String : "failed");
        exit(2);
    }
}

// Compute binary32 bits for n / (divisor * 2^fraction) using exact
// quotient and remainder. The smallest positive result here is normal.
static Word rounded(uint64_t n, int fraction, Word divisor, Word largest) {
    if (largest >= 0x7f800000u) {
        return largest == 0x7f800000u ? largest : 0x7fc00000u;
    }
    if (!n) return 0;

    int e = 63 - std::countl_zero(n);
    // Dividing by 3 can lower the exponent by at most two.
    while (Wide(n) * 4 < (Wide(divisor) << (e + 2))) --e;
    Wide numerator = Wide(n) << std::max(23 - e, 0);
    Wide denominator = Wide(divisor) << std::max(e - 23, 0);
    Word q = Word(numerator / denominator);
    Wide twice = (numerator % denominator) * 2;
    q += twice > denominator || (twice == denominator && (q & 1));
    require(q >= (1u << 23) && q <= (1u << 24), "normalized quotient");
    // Addition propagates the carry when rounding produces 2^24.
    return (Word(127 + e - fraction) << 23) + (q - (1u << 23));
}

static uint64_t next_bits(uint64_t &state) {
    state ^= state << 13;
    state ^= state >> 7;
    state ^= state << 17;
    return state;
}

static uint64_t make_sum(size_t i, uint64_t &state) {
    unsigned width = 1 + i % 60;
    uint64_t limit = 1ull << width;
    size_t group = (i / 60) % 14;
    switch (group) {
        case 0: return 0;
        case 1: return limit - 1;
        case 2: return limit / 2;
        case 3: return (limit / 2 + 1) % limit;
        case 4: case 5: case 6:
        case 7: case 8: case 9: {
            // Ties and their integer neighbors, including quotients
            // whose last retained bit is even, odd or about to carry.
            unsigned shift = 1 + i % 34;
            uint64_t sig = (next_bits(state) & 0x7fffffu) | 0x800000u;
            if (i % 17 == 0) sig = 0xffffffu;
            uint64_t midpoint = (sig << shift) + (1ull << (shift - 1));
            return midpoint * (group >= 7 ? 3 : 1) + (group - 4) % 3 - 1;
        }
        default: return next_bits(state) & (limit - 1);
    }
}

static void compare(const char *name, size_t index, uint64_t sum, Word actual, Word expected) {
    if (actual == expected) return;
    fprintf(stderr, "%s lane=%zu n=%016llx actual=%08x expected=%08x\n",
            name, index, static_cast<unsigned long long>(sum), actual, expected);
    exit(2);
}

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
    desc.computeFunction = [library newFunctionWithName:@"verify_sums"];
    require(desc.computeFunction != nil, "verify_sums");
    auto validation = validate ? MTLShaderValidationEnabled : MTLShaderValidationDisabled;
    desc.shaderValidation = validation;
    auto pipeline = [device newComputePipelineStateWithDescriptor:desc
                                                         options:MTLPipelineOptionNone
                                                      reflection:nil error:&error];
    require(pipeline && pipeline.shaderValidation == validation, "pipeline validation mode", error);
    require(pipeline.maxTotalThreadsPerThreadgroup >= 64, "threadgroup size");

    constexpr size_t count = 65536;
    auto input = [device newBufferWithLength:count * sizeof(Input) options:MTLResourceStorageModeShared];
    auto output = [device newBufferWithLength:count * sizeof(Output) options:MTLResourceStorageModeShared];
    require(input && output, "buffers");
    auto in = static_cast<Input *>(input.contents);
    auto out = static_cast<Output *>(output.contents);
    memset(out, 0xee, output.length);
    uint64_t state = 0x1ab030f0a12e1107ull;
    for (size_t i = 0; i < count; ++i) {
        for (int c = 0; c < 4; ++c) {
            size_t j = i * 4 + c;
            uint64_t n = make_sum(j, state);
            require(n < (1ull << 60), "sum bound");
            in[i].lo.lane[c] = Word(n);
            in[i].hi.lane[c] = Word(n >> 32);
            Word special = 0x477e0000u;
            if (j % 379 == 1) special = 0x7f800000u;
            if (j % 503 == 10) special = 0x7fc00001u;
            in[i].largest.lane[c] = special;
        }
    }

    auto command = [queue commandBuffer];
    auto encoder = [command computeCommandEncoder];
    require(command && encoder, "command encoder");
    [encoder setComputePipelineState:pipeline];
    [encoder setBuffer:input offset:0 atIndex:0];
    [encoder setBuffer:output offset:0 atIndex:1];
    [encoder dispatchThreads:MTLSizeMake(count, 1, 1) threadsPerThreadgroup:MTLSizeMake(64, 1, 1)];
    [encoder endEncoding];
    [command commit];
    [command waitUntilCompleted];
    require(command.status == MTLCommandBufferStatusCompleted, "execution", command.error);

    size_t planes = 0, corners = 0;
    for (size_t i = 0; i < count; ++i) {
        const Output &r = out[i];
        for (int c = 0; c < 4; ++c) {
            size_t j = i * 4 + c;
            uint64_t n = (uint64_t(in[i].hi.lane[c]) << 32) | in[i].lo.lane[c];
            Word special = in[i].largest.lane[c];
            Word p = rounded(n, 36, 1, special);
            Word v = rounded(n, 44, 1, special);
            Word q = rounded(n, 36, 3, special);
            compare("plane", j, n, r.plane.lane[c], p);
            compare("volume", j, n, r.volume.lane[c], v);
            compare("corner", j, n, r.corner.lane[c], q);
            compare("folded plane", j, n, r.folded_plane.lane[c], p);
            compare("folded volume", j, n, r.folded_volume.lane[c], v);
            compare("folded corner", j, n, r.folded_corner.lane[c], q);

            int drop = std::max(0, 32 - std::countl_zero(n));
            uint64_t shortened = (n >> drop) << drop;
            Word tp = rounded(shortened, 36, 1, special);
            Word tq = rounded(shortened, 36, 3, special);
            compare("truncated plane", j, n, r.truncated_plane.lane[c], tp);
            compare("truncated corner", j, n, r.truncated_corner.lane[c], tq);
            planes += tp != p;
            corners += tq != q;
        }
    }
    require(planes && corners, "rounding sensitivity");
    printf("lanes=%zu strict=%zu errors=0\n", count * 4, count * 4 * 6);
    printf("truncated=%zu plane_differences=%zu corner_differences=%zu\n",
           count * 4 * 2, planes, corners);
}

int main(int argc, char **argv) {
    require(argc == 2 && (!strcmp(argv[1], "0") || !strcmp(argv[1], "1")), "validation mode");
    @autoreleasepool {
        run(argv[1][0] == '1');
    }
}
