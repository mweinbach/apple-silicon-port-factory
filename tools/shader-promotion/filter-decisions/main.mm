// Check every input and both guard regions on the host. No shader assets required.
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <algorithm>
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

// Round-to-nearest, ties-to-even. The upper midpoint squared is
// T^2 * (1 + 2^-23 + 2^-48). Only the first successor still rounds to T.
constexpr uint32_t Low = 125u << 23, Middle = 127u << 23, High = 129u << 23;
static uint32_t expected(uint32_t bits) {
    if (bits < Low || bits > High + 1)
        return 0;
    return 1 + uint32_t(bits > Low + 1) + uint32_t(bits > Middle + 1);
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
        auto function = [library newFunctionWithName:@"check_decisions"];
        require(function, "entry point");
        auto pipeline = [device newComputePipelineStateWithFunction:function error:&error];
        require(pipeline && pipeline.maxTotalThreadsPerThreadgroup >= 64, "pipeline", error);
        require((pipeline.shaderValidation == MTLShaderValidationEnabled) == validated,
                "unexpected pipeline validation mode");
        auto queue = [device newCommandQueue];
        constexpr uint32_t Start = 124u << 23, End = 130u << 23, Batch = 1u << 19;
        constexpr uint32_t Pad = 64, Words = Batch + 2 * Pad;
        static_assert((End - Start) % Batch == 0);
        auto results = [device newBufferWithLength:Words * sizeof(uint32_t)
                                          options:MTLResourceStorageModeShared];
        require(queue && results, "queue and readback buffer");
        auto data = static_cast<uint32_t *>(results.contents);
        uint32_t checked = 0, mistakes = 0;
        for (uint32_t base = Start; base < End; base += Batch) {
            @autoreleasepool {
                constexpr uint32_t Canary = 0xbaadf00du;
                std::fill_n(data, Words, Canary);
                auto command = [queue commandBuffer];
                auto encoder = [command computeCommandEncoder];
                require(command && encoder, "compute pass");
                [encoder setComputePipelineState:pipeline];
                [encoder setBytes:&base length:sizeof(base) atIndex:0];
                [encoder setBuffer:results offset:Pad * sizeof(uint32_t) atIndex:1];
                [encoder dispatchThreads:MTLSizeMake(Batch, 1, 1)
                   threadsPerThreadgroup:MTLSizeMake(64, 1, 1)];
                [encoder endEncoding];
                [command commit];
                [command waitUntilCompleted];
                require(command.status == MTLCommandBufferStatusCompleted && !command.error,
                        "dispatch", command.error);
                for (unsigned i = 0; i < Pad; ++i)
                    require(data[i] == Canary && data[Pad + Batch + i] == Canary, "guard region");
                for (unsigned i = 0; i < Batch; ++i) {
                    uint32_t bits = base + i, word = data[Pad + i], want = expected(bits);
                    // For a positive normal denominator in this domain the
                    // nearest representable larger numerator already gives a
                    // quotient strictly above the rounding midpoint.
                    uint32_t actual = word & ~0x30u;
                    uint32_t reference = (bits << 16) | 0xcc00u | (want << 2) | want;
                    if (actual != reference) {
                        fprintf(stderr, "input %08x result %08x expected %08x\n",
                                bits, actual, reference);
                        return 1;
                    }
                    bool wrong = ((word >> 4) & 3u) != want;
                    require(wrong == (bits == Low + 1 || bits == Middle + 1 || bits == High + 1),
                            "wrong result in the deliberate squared comparison");
                    mistakes += wrong;
                    ++checked;
                }
            }
        }
        require(checked == End - Start && mistakes == 3, "incomplete checks");
        printf("device=%s roots=%u ratio_pairs=%u wrong_square=%u\n",
               device.name.UTF8String, checked, 4 * checked, mistakes);
        return 0;
    }
}
