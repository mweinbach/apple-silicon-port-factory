// Validate every SIMD group including the exact input interval and both red zones.
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <algorithm>
#include <bit>
#include <cmath>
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

struct Axes {
    uint32_t origin[4], stats[4], errors[4], checks[4], sample[4];
};
struct Blends {
    uint32_t origin[4], midpoint[4], blend[4], sample[4], stats[4], example[4], trials[4];
};
static_assert(sizeof(Axes) == 80 && sizeof(Blends) == 112);

template<class Row, uint32_t Steps, uint64_t End, class Check>
static void run(id<MTLDevice> device, id<MTLLibrary> library, NSString *entry,
                bool validated, uint32_t mode, Check check) {
    NSError *error = nil;
    auto function = [library newFunctionWithName:entry];
    require(function, "entry point");
    auto pipeline = [device newComputePipelineStateWithFunction:function error:&error];
    require(pipeline && pipeline.maxTotalThreadsPerThreadgroup >= 64, "pipeline", error);
    require((pipeline.shaderValidation == MTLShaderValidationEnabled) == validated,
            "unexpected pipeline validation mode");
    auto queue = [device newCommandQueue];
    constexpr uint32_t Threads = 32768;
    constexpr uint64_t Batch = Threads * Steps;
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
    uint64_t total = 0;
    for (uint64_t base = 0; base < End; base += Batch) {
        @autoreleasepool {
            uint32_t start[] = {uint32_t(base), mode};
            memset(words, 0xf3, buffer.length);
            auto command = [queue commandBuffer];
            auto encoder = [command computeCommandEncoder];
            require(command && encoder, "command and encoder");
            [encoder setComputePipelineState:pipeline];
            [encoder setBuffer:buffer offset:sizeof(Row) atIndex:1];
            [encoder setBytes:start length:sizeof(start) atIndex:0];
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
                check(r, uint32_t(x));
                total += n;
            }
        }
    }
    printf("entry=%s mode=%u count=%llu width=%u bytes=%lu\n",
           entry.UTF8String, mode, total, width, (unsigned long)buffer.length);
    require(total == End, "incomplete input coverage");
}

static void axes(id<MTLDevice> device, id<MTLLibrary> library, bool validated) {
    uint64_t stats[4] = {}, errors[4] = {}, checks[4] = {}, samples = 0;
    bool good = true;
    run<Axes, 32, 1ull << 26>(device, library, @"check_axes", validated, 0,
        [&](const Axes& r, uint32_t start) {
            if (start < (1u << 23))
                samples += r.sample[0] != (0x3f000000u | start);
            for (unsigned k = 0; k < 4; ++k) {
                stats[k] += r.stats[k];
                errors[k] += r.errors[k];
                checks[k] += r.checks[k];
                if (good && (r.errors[k] || r.checks[k] || samples)) {
                    printf("first_bad_group=%08x\n", start);
                    good = false;
                }
            }
        });
    auto show = [](const char *name, const uint64_t (&v)[4]) {
        printf("%s=%llu,%llu,%llu,%llu\n", name, v[0], v[1], v[2], v[3]);
    };
    show("naive_misses,tiny,cutoff,other", stats);
    show("axis_x,axis_y,major2,area", errors);
    show("nonfinite,domain,range,axis_aligned", checks);
    require(good, "ellipse mismatch");
    require(stats[1] == (1u << 23) && stats[0] >= stats[1],
            "lost sensitivity to naive normalization");
}

static void blends(id<MTLDevice> device, id<MTLLibrary> library, bool validated) {
    for (uint32_t mode = 0; mode < 3; ++mode) {
        uint64_t trials[4] = {};
        uint64_t stats[4] = {}, midpoint = 0, blend = 0, samples = 0, independent = 0;
        bool first = true;
        run<Blends, 128, 1ull << 32>(device, library, @"check_blends", validated, mode,
            [&](const Blends& r, uint32_t x) {
                if (first && r.example[3]) {
                    printf("first mode=%u index=%08x a=%08x b=%08x f=%08x\n", mode,
                           r.example[0], r.example[1], r.example[2], r.example[3]);
                    first = false;
                }
                for (unsigned k = 0; k < 4; ++k) {
                    stats[k] += r.stats[k];
                    trials[k] += r.trials[k];
                    midpoint += r.midpoint[k];
                    blend += r.blend[k];
                    if (mode != 0)
                        continue;
                    float a = float(std::bit_cast<_Float16>(uint16_t(x >> 16)));
                    float b = float(std::bit_cast<_Float16>(uint16_t(x + k)));
                    if (std::isfinite(a) && std::isfinite(b)) {
                        float ref = float((double(a) + double(b)) * 0.5);
                        samples++;
                        independent += std::bit_cast<uint32_t>(ref) != r.sample[k];
                    }
                }
            });
        printf("midpoint=%llu blend=%llu independent_errors=%llu independent_samples=%llu "
               "naive=%llu nan=%llu weights=%llu equal=%llu\n",
               midpoint, blend, independent, samples, stats[0], stats[1], stats[2], stats[3]);
        printf("prior_midpoint=%llu prior_interior=%llu unclamped=%llu lost_zero=%llu\n",
               trials[0], trials[1], trials[2], trials[3]);
        require(!trials[0] && !trials[1], "prior specialization mismatch");
        if (mode == 0)
            require(trials[3] == 1, "negative zero control");
        if (mode == 2)
            require(trials[2] > 0, "lost sensitivity to missing endpoint clamps");
        require(!stats[2] && stats[3], "weight or equality coverage");
        if (mode == 0)
            require(samples && stats[1], "missing finite or non-finite controls");
        if (mode == 2)
            require(stats[0], "lost sensitivity to naive midpoint");
        require(!midpoint && !blend && !independent, "weighted sample mismatch");
    }
}

struct Squares {
    uint32_t origin[4], footprint[4], cover[4], negative[4], firstBad[4], sample[4], plane[4];
};
static_assert(sizeof(Squares) == 112);

static void squares(id<MTLDevice> device, id<MTLLibrary> library, bool validated, NSString *entry) {
    uint64_t errors[4] = {}, cover[4] = {}, negative[4] = {}, samples = 0, plane[4] = {};
    uint32_t bad[4] = {~0u, ~0u, ~0u, ~0u};
    run<Squares, 32, 1ull << 26>(device, library, entry, validated, 0,
        [&](const Squares& r, uint32_t start) {
            if (start < (1u << 23)) {
                // With one nonzero component h in [0.5,1), the major
                // vector is exactly (h,0) and the ratio before limiting
                // by the texel span is two. A span equal to one is one tap.
                unsigned shift = 1 + ((start >> 2) % 15);
                uint32_t taps = shift == 1 && start == 0 ? 1u : 2u;
                samples += r.sample[0] != (0x3f000000u | start) || r.sample[1] || r.sample[3] != taps;
                if (start == 0)
                    samples += r.sample[2] != std::bit_cast<uint32_t>(-1.0f);
            }
            for (unsigned k = 0; k < 4; ++k) {
                errors[k] += r.footprint[k];
                cover[k] += r.cover[k];
                plane[k] += r.plane[k];
                negative[k] += r.negative[k];
                require((r.footprint[k] == 0) == (r.firstBad[k] == ~0u), "bad failure marker");
                bad[k] = std::min(bad[k], r.firstBad[k]);
            }
        });
    auto show = [](const char *name, const uint64_t (&v)[4]) {
        printf("%s=%llu,%llu,%llu,%llu\n", name, v[0], v[1], v[2], v[3]);
    };
    show("span_x,span_y,lod,taps", errors);
    if (![entry isEqualToString:@"check_squares"]) {
        show("plane_x,plane_y,plane_lod,plane_taps", plane);
        require(!(plane[0] || plane[1] || plane[2] || plane[3]), "unequal one-tap plan");
    }
    show("one,two,nonfinite,exceptional", cover);
    show("reordered,small_component,two_taps,small_cases", negative);
    printf("first_bad=%08x,%08x,%08x,%08x sample_errors=%llu\n",
           bad[0], bad[1], bad[2], bad[3], samples);
    require(cover[0] && cover[1] && cover[2] && cover[3] &&
            cover[0] + cover[1] == (1ull << 26), "incomplete tap range");
    require(!samples && !(errors[0] || errors[1] || errors[2] || errors[3]), "unequal footprint");
    require(negative[1] > 0 && negative[2] > 0 && negative[3] == (1u << 22),
            "lost sensitivity to changing scale order");
}


struct Quarters {
    uint32_t origin[4], errors[4], controls[4], sample[4];
};
static_assert(sizeof(Quarters) == 64);

static void quarters(id<MTLDevice> device, id<MTLLibrary> library, bool validated) {
    uint64_t errors[4] = {}, controls[4] = {}, samples = 0;
    run<Quarters, 128, 1ull << 32>(device, library, @"check_quarters", validated, 0,
        [&](const Quarters& r, uint32_t start) {
            for (unsigned k = 0; k < 4; ++k) {
                errors[k] += r.errors[k];
                controls[k] += r.controls[k];
                uint32_t word = start ^ ((k & 1u) << 31);
                uint32_t magnitude = word & 0x7fffffffu;
                if (magnitude > 0x7f800000u) continue;
                float expected = magnitude < 0x01800000u
                    ? std::bit_cast<float>(word & 0x80000000u)
                    : std::bit_cast<float>(word) * 0.25f;
                samples += r.sample[k] != std::bit_cast<uint32_t>(expected);
            }
        });
    printf("quarter_x,y,old_oracle,new_oracle=%llu,%llu,%llu,%llu sample_errors=%llu\n",
           errors[0], errors[1], errors[2], errors[3], samples);
    printf("nan,negative_finite,wrong_half,invalid_nan=%llu,%llu,%llu,%llu\n",
           controls[0], controls[1], controls[2], controls[3]);
    require(!samples && !(errors[0] || errors[1] || errors[2] || errors[3]), "unequal offsets");
    require(controls[0] == 16777214 && controls[1] == 0x7f800000u &&
            controls[2] == (506ull << 23) && !controls[3], "quarter interval or negative control");
}

struct Scale {
    uint32_t origin[4], ratio[4], scaled[4], controls[4], witness[4], bad[4];
};
static_assert(sizeof(Scale) == 96);

static void scales(id<MTLDevice> device, id<MTLLibrary> library, bool validated) {
    uint64_t errors[4] = {}, scaled[4] = {}, controls[4] = {}, sample = 0;
    uint32_t bad[4] = {~0u, ~0u, ~0u, ~0u};
    constexpr uint64_t End = 15ull << 23;
    run<Scale, 64, End>(device, library, @"check_scales", validated, 0,
        [&](const Scale& r, uint32_t start) {
            uint32_t sig = start & 0x007fffffu;
            sample += r.witness[1] != (0x00800000u | sig) || r.witness[3] != (0x80800000u | sig);
            for (unsigned k = 0; k < 4; ++k) {
                errors[k] += r.ratio[k];
                scaled[k] += r.scaled[k];
                controls[k] += r.controls[k];
                require((r.ratio[k] == 0) == (r.bad[k] == ~0u), "bad failure marker");
                bad[k] = std::min(bad[k], r.bad[k]);
            }
        });
    auto show = [](const char *name, const uint64_t (&v)[4]) {
        printf("%s=%llu,%llu,%llu,%llu\n", name, v[0], v[1], v[2], v[3]);
    };
    show("prev,tie,next,prev2", errors);
    show("pos_underflow,pos_normal,neg_underflow,neg_normal", scaled);
    show("wrong_equal,observed_two,pos_ref,neg_ref", controls);
    printf("first_bad=%08x,%08x,%08x,%08x sample_errors=%llu\n",
           bad[0], bad[1], bad[2], bad[3], sample);
    require(!sample && controls[0] == End && !controls[2] && !controls[3], "scale control");
    require(!(scaled[0] || scaled[1] || scaled[2] || scaled[3]), "different scaled word");
    require(controls[1] == End && !(errors[0] || errors[1] || errors[2] || errors[3]),
            "different ratio decision");
}

struct Roots {
    uint32_t origin[4], errors[4], controls[4], sample[4];
};
static_assert(sizeof(Roots) == 64);

static void roots(id<MTLDevice> device, id<MTLLibrary> library, bool validated) {
    uint64_t errors[4] = {}, controls[4] = {}, samples = 0;
    run<Roots, 128, (254ull << 23)>(device, library, @"check_roots", validated, 0,
        [&](const Roots& r, uint32_t start) {
            for (unsigned k = 0; k < 4; ++k) {
                errors[k] += r.errors[k];
                controls[k] += r.controls[k];
            }
            uint32_t word = start + 0x00800000u;
            float root = std::sqrt(std::bit_cast<float>(word));
            int exponent;
            float fraction = std::frexp(root, &exponent);
            auto expected = uint32_t(exponent - int(fraction == 0.5f) + 64);
            samples += r.sample[0] != word || r.sample[1] != std::bit_cast<uint32_t>(root) ||
                       r.sample[2] != expected || r.sample[3] != expected;
        });
    printf("root_delta,old_oracle,new_oracle,wrong_marker=%llu,%llu,%llu,%llu sample_errors=%llu\n",
           errors[0], errors[1], errors[2], errors[3], samples);
    printf("power,successor,second_successor,wrong_ceiling=%llu,%llu,%llu,%llu\n",
           controls[0], controls[1], controls[2], controls[3]);
    require(!samples && !(errors[0] || errors[1] || errors[2] || errors[3]), "root thresholds");
    require(controls[0] == 127 && controls[1] == 127 && controls[2] == 127 &&
            controls[3] == 127, "missing root boundary or insensitive control");
}

struct Gaps {
    uint32_t origin[4], errors[4], controls[4], sample[4];
};
static_assert(sizeof(Gaps) == 64);

static void gaps(id<MTLDevice> device, id<MTLLibrary> library, bool validated, uint32_t mode) {
    uint64_t errors[4] = {}, controls[4] = {}, samples = 0, separate = 0, fmaSplit = 0;
    run<Gaps, 128, (258ull << 23)>(device, library, @"check_gaps", validated, mode,
        [&](const Gaps& r, uint32_t start) {
            require(r.origin[3] == 32, "calibrated sample width");
            for (int k = 0; k < 4; ++k) {
                errors[k] += r.errors[k];
                controls[k] += r.controls[k];
            }
            const uint32_t word = (start >> 1) | (start << 31);
            const uint32_t x = mode == 0 ? 0 : std::bit_cast<uint32_t>(-0x1p-26f);
            samples += r.sample[0] != word || r.sample[1] != x || r.sample[2] != r.sample[3];
            if (word >= 0x00800000u) {
                float a = std::bit_cast<float>(x), b = std::bit_cast<float>(word);
                // With equal diagonals the exact norm is |b|. Squaring
                // first would underflow in the independent CPU check.
                // Preserve the separately rounded multiply as a control.
                volatile float product = b * b;
                float rounded = mode == 0 ? std::abs(b) : std::sqrt(a * a + product);
                float norm = mode == 0 ? std::abs(b) : std::sqrt(std::fma(b, b, a * a));
                uint32_t bits = std::bit_cast<uint32_t>(rounded);
                separate += r.sample[2] != bits || r.sample[3] != bits;
                fmaSplit += norm != rounded;
                auto value = std::bit_cast<uint32_t>(norm);
                samples += r.sample[2] != value || r.sample[3] != value;
            }
        });
    printf("mode=%u changed=%llu prior_model=%llu candidate_model=%llu insensitive=%llu samples=%llu\n",
           mode, errors[0], errors[1], errors[2], errors[3], samples);
    printf("normal=%llu naive=%llu tiny=%llu zeros=%llu separate=%llu split=%llu\n",
           controls[0], controls[1], controls[2], controls[3], separate, fmaSplit);
    require(separate == (mode ? 151 : 0) && fmaSplit == separate, "independent split model");
    require(!(errors[0] || errors[1] || errors[2] || errors[3] || samples), "gap comparison");
    require(controls[0] == (256ull << 23) && controls[2] == (102ull << 23), "coverage");
    if (!mode) require(controls[1] >= controls[2] && controls[3] == 2, "negative control");
    else require(!controls[1] && controls[3] == 0, "separated inputs");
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
        printf("device=%s validation=%d\n", device.name.UTF8String, validated);
        axes(device, library, validated);
        blends(device, library, validated);
        squares(device, library, validated, @"check_squares");
        squares(device, library, validated, @"check_scaled_squares");
        squares(device, library, validated, @"check_zero_squares");
        quarters(device, library, validated);
        scales(device, library, validated);
        roots(device, library, validated);
        gaps(device, library, validated, 0);
        gaps(device, library, validated, 1);
        return 0;
    }
}
