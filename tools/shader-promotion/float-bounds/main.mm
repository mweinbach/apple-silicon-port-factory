// Validate every SIMD group including the exact input interval and both red zones.
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <algorithm>
#include <bit>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <cstdint>

static void require(bool good, const char *message, NSError *error = nil) {
    if (good)
        return;
    fprintf(stderr, "FAILED: %s %s\n", message, error ? error.description.UTF8String : "");
    exit(2);
}

struct Row {
    uint32_t origin[4], stats[4], clamps[4], limits[4], sample[4], composed[4], observed[4], slopes[4];
    uint32_t casts[4], converted[4], levels[4], rootChecks[4], extrema[4], fractions[4], repaired[4], rawDiff[4];
};
static_assert(sizeof(Row) == 256);

static uint32_t positive(uint32_t word) {
    return word < 0x00800000u || word > 0x7f800000u ? 0u : word;
}

int main(int argc, char **argv) {
    @autoreleasepool {
        require(argc == 2 && (!strcmp(argv[1], "1") || !strcmp(argv[1], "0")),
                "expected validation 0 or 1");
        bool validated = !strcmp(argv[1], "1");
        auto device = MTLCreateSystemDefaultDevice();
        require(device && device.hasUnifiedMemory && [device supportsFamily:MTLGPUFamilyApple9],
                "use a Mac with Apple family 9 or newer");
        NSError *error = nil;
        auto url = [NSURL fileURLWithPath:@"probe.metallib"];
        auto library = [device newLibraryWithURL:url error:&error];
        require(library, "offline library", error);
        auto function = [library newFunctionWithName:@"check_words"];
        require(function, "entry point");
        auto pipeline = [device newComputePipelineStateWithFunction:function error:&error];
        require(pipeline && pipeline.maxTotalThreadsPerThreadgroup >= 64, "pipeline", error);
        require((pipeline.shaderValidation == MTLShaderValidationEnabled) == validated,
                "unexpected pipeline validation mode");
        auto queue = [device newCommandQueue];
        constexpr uint32_t Threads = 32768, Steps = 128;
        constexpr uint64_t Batch = Threads * Steps, End = 1ull << 32;
        static_assert(End % Batch == 0);
        const uint32_t width = pipeline.threadExecutionWidth;
        require(width && width <= 64 && 64 % width == 0, "SIMD group shape");
        const uint32_t groups = Threads / width;
        auto buffer = [device newBufferWithLength:(groups + 2) * sizeof(Row)
                                         options:MTLResourceStorageModeShared];
        require(queue && buffer, "queue and shared buffer");
        auto words = static_cast<Row *>(buffer.contents);
        Row guard;
        memset(&guard, 0xf3, sizeof(guard));
        uint64_t total = 0, stats[4] = {}, clamps[4] = {}, limits[4] = {}, samples = 0;
        uint64_t composed[4] = {}, observed[4] = {}, slopes[4] = {};
        uint64_t casts[4] = {}, conversions[4] = {}, levels[4] = {};
        uint64_t rootChecks[4] = {}, extrema[4] = {}, fractions[4] = {};
        uint64_t repaired[4] = {}, rawDiff[4] = {};
        uint32_t firstFailure = 0;
        bool good = true;
        for (uint64_t base = 0; base < End; base += Batch) {
            @autoreleasepool {
                uint32_t start = uint32_t(base);
                memset(words, 0xf3, buffer.length);
                auto command = [queue commandBuffer];
                auto encoder = [command computeCommandEncoder];
                require(command && encoder, "command and encoder");
                [encoder setComputePipelineState:pipeline];
                [encoder setBuffer:buffer offset:sizeof(Row) atIndex:1];
                [encoder setBytes:&start length:sizeof(start) atIndex:0];
                [encoder dispatchThreads:MTLSizeMake(Threads, 1, 1) threadsPerThreadgroup:MTLSizeMake(64, 1, 1)];
                [encoder endEncoding];
                [command commit];
                [command waitUntilCompleted];
                require(command.status == MTLCommandBufferStatusCompleted && !command.error,
                        "compute completion", command.error);
                require(!memcmp(&guard, words, sizeof(Row)) &&
                        !memcmp(&guard, words + groups + 1, sizeof(Row)), "readback guard");
                for (uint32_t i = 0; i < groups; ++i) {
                    const Row& r = words[i + 1];
                    uint64_t n = width * Steps, x = base + n * i;
                    uint32_t checksum = uint32_t(n * x + (n - 1) * n / 2);
                    require(r.origin[0] == x && r.origin[1] == n &&
                            r.origin[2] == checksum && r.origin[3] == width, "unverified interval");
                    uint32_t p = positive(uint32_t(x));
                    // Only convert a finite input in [0, 2^32). The host
                    // is independent of the shader's integer decoder.
                    uint32_t integer = x > 0x7f800000u ? 0u :
                        (x >= 0x4f800000u ? UINT32_MAX : uint32_t(std::bit_cast<float>(uint32_t(x))));
                    for (unsigned k = 0; k < 4; ++k) {
                        rootChecks[k] += r.rootChecks[k];
                        extrema[k] += r.extrema[k];
                        fractions[k] += r.fractions[k];
                        repaired[k] += r.repaired[k];
                        rawDiff[k] += r.rawDiff[k];
                        casts[k] += r.casts[k];
                        levels[k] += r.levels[k];
                        conversions[k] += integer != r.converted[k];
                        stats[k] += r.stats[k];
                        clamps[k] += r.clamps[k];
                        limits[k] += r.limits[k];
                        composed[k] += r.composed[k];
                        observed[k] += r.observed[k];
                        slopes[k] += r.slopes[k];
                        samples += r.sample[k] != (k < 3 ? std::min(0x3f800000u, p) : p);
                        if (good && (r.clamps[k] || r.limits[k] || (k < 3 && r.composed[k]) ||
                                     (k < 3 && r.observed[k]) || (k < 2 && (r.slopes[k] || r.fractions[k])) ||
                                     (k < 3 && (r.rootChecks[k] || r.extrema[k])) ||
                                     (k < 3 && (r.casts[k] || r.levels[k])) || conversions[k] ||
                                     r.repaired[k] || r.rawDiff[k] || samples || r.stats[2])) {
                            good = false;
                            firstFailure = uint32_t(x);
                        }
                    }
                    total += n;
                }
            }
        }
        auto show = [](const char *name, const uint64_t (&v)[4]) {
            printf("%s=%llu,%llu,%llu,%llu\n", name, v[0], v[1], v[2], v[3]);
        };
        printf("device=%s validation=%d words=%llu width=%u buffer=%lu sampled_errors=%llu first_bad_group=%08x\n",
               device.name.UTF8String, validated, total, width, (unsigned long)buffer.length, samples, firstFailure);
        show("nan,reversed_wrong,reversed_unexpected,positive_tiny", stats);
        show("original,ordered,numeric,lower", clamps);
        show("positive_right,positive_left,negative_right,negative_left", limits);
        show("integer_cap,ramp,nan_ramp,interior", composed);
        show("mip_bits,integer,fraction,raw_differences", observed);
        show("slope_integer,slope_fraction,two_nan,one_nan", slopes);
        show("cast_checked,predicated,capped,missing_saturation", casts);
        show("level_zero,varying,fifteen,wrong_lower_first", levels);
        show("root_ordered,numeric,changed,wrong_abs", rootChecks);
        show("pair_ordered,numeric,consumers,raw_differences", extrema);
        // abs(x) keeps negative normals, negative infinity and NaNs.
        require(rootChecks[3] == (254ull << 23) + 1 + 16777214, "wrong root negative control");
        require(extrema[3] > 0, "missing raw extremum differences");
        show("frc_reference_step,integer,bounded,predicated", repaired);
        show("frc_bits_step,integer,bounded,predicated", rawDiff);
        show("fraction_word,upper_test,unordered,uncapped_at_one", fractions);
        require(fractions[2] == (2ull << 23), "missing nonfinite fractions");
        // 101 complete negative binades plus the tie at -2^-25.
        require(fractions[3] == (101ull << 23) + 1, "fraction negative control");
        require(levels[3] == 16777214, "wrong mip clamp negative control");
        show("host_sample_errors_decoder,checked,predicated,capped", conversions);
        // [2^32, +inf] consists of exponents 159..254 plus one infinity.
        require(casts[3] == (96ull << 23) + 1, "wrong overflow negative control");
        require(observed[3] == 16252928, "unexpected raw mip differences");
        require(slopes[2] == 2154508 && slopes[3] == 564019174, "unordered slope coverage");
        require(composed[3] == 8388607, "incorrect ramp interval");
        require(total == End, "incomplete binary32 coverage");
        require(good, "discrepancy in a checked output");
        require(stats[0] == 16777214 && stats[1] == stats[0] && !stats[2] && stats[3] == 8388607,
                "denormal policy or deliberate reversed clamp differs");
        return 0;
    }
}
