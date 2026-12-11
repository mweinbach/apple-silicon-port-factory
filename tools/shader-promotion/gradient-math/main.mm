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
    uint32_t origin[4], midpoint[4], blend[4], sample[4], stats[4], example[4];
};
static_assert(sizeof(Axes) == 80 && sizeof(Blends) == 96);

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
        require(!stats[2] && stats[3], "weight or equality coverage");
        if (mode == 0)
            require(samples && stats[1], "missing finite or non-finite controls");
        if (mode == 2)
            require(stats[0], "lost sensitivity to naive midpoint");
        require(!midpoint && !blend && !independent, "weighted sample mismatch");
    }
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
        return 0;
    }
}
