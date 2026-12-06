#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <algorithm>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
using namespace std;
// Chunking keeps the shared readback to 64 MiB. Every invocation also echoes
// its source word, so a missing chunk cannot masquerade as agreement.
constexpr unsigned N = 1u << 22, K = 4;
struct Sample {
    unsigned echo, original, candidate, repeated;
};

static_assert(sizeof(Sample) == 16);
static void check(bool ok, const char *what, NSError *e = nil) {
    if (!ok) {
        fprintf(stderr, "ERROR %s %s\n", what, e ? e.description.UTF8String : "");
        exit(2);
    }
}
int main() {
    @autoreleasepool {
        NSError *e = nil;
        auto d = MTLCreateSystemDefaultDevice();
        check(d != nil, "device");
        auto queue = [d newCommandQueue];
        check(queue != nil, "queue");
        auto lib = [d newLibraryWithURL:[NSURL fileURLWithPath:@"check.metallib"] error:&e];
        check(lib != nil, "library", e);
        auto fn = [lib newFunctionWithName:@"probe"];
        check(fn != nil, "function");
        auto ps = [d newComputePipelineStateWithFunction:fn error:&e];
        check(ps != nil, "ps", e);
        auto buff = [d newBufferWithLength:sizeof(Sample) * (N + 2)
                                   options:MTLResourceStorageModeShared];
        check(buff != nil, "buffer");
        auto results = static_cast<Sample *>(buff.contents) + 1;
        Sample guard;
        memset(&guard, 0xaf, sizeof(guard));
        memset(buff.contents, 0xaf, buff.length);
        uint64_t diff[K] = {}, ieee[K] = {}, ftz[K] = {}, bad[K] = {}, echo = 0, read = 0;
        unsigned firstdiff[K] = {};
        for (uint64_t start = 0; start < (1ull << 32); start += N)
            @autoreleasepool {
                uint32_t seed = unsigned(start);
                auto cb = [queue commandBuffer];
                auto en = [cb computeCommandEncoder];
                [en setComputePipelineState:ps];
                [en setBuffer:buff offset:16 atIndex:0];
                [en setBytes:&seed length:4 atIndex:1];
                [en dispatchThreads:MTLSizeMake(N, 1, 1)
                    threadsPerThreadgroup:MTLSizeMake(256, 1, 1)];
                [en endEncoding];
                [cb commit];
                [cb waitUntilCompleted];
                check(cb.status == MTLCommandBufferStatusCompleted, "command", cb.error);
                check(!memcmp(buff.contents, &guard, 16) && !memcmp(results + N, &guard, 16),
                      "guards");
                for (unsigned j = 0; j < N; ++j) {
                    unsigned bits = seed + j;
                    const auto v = results[j];
                    echo += v.echo != bits;
                    // The bit order on the nonnegative finite interval is numeric order.
                    // Both signs of NaN and every negative input map to positive zero.
                    unsigned wanted = bits <= 0x7f800000u ? min(bits, 0x3f800000u) : 0u;
                    // Pin the FTZ behavior of the target Apple GPU separately from IEEE.
                    unsigned flush = bits < 0x00800000u ? 0u : wanted;
                    unsigned words[K] = {v.original, v.candidate, v.repeated,
                                         v.candidate & 0x7fffffffu};
                    for (unsigned i = 0; i < K; i++) {
                        unsigned w = words[i];
                        ieee[i] += w != wanted;
                        ftz[i] += w != flush;
                        bad[i] += w != wanted && w != flush;
                        if (w != v.original) {
                            if (!diff[i])
                                firstdiff[i] = bits;
                            ++diff[i];
                        }
                    }
                }
                read += N;
            }
        printf("device=%s samples=%llu bad_echo=%llu\n", d.name.UTF8String,
               (unsigned long long)read, (unsigned long long)echo);
        const char *names[K] = {"control", "precise", "repeated", "absolute_bits"};
        for (unsigned i = 0; i < K; i++)
            printf("%s original=%llu ieee=%llu ftz=%llu outside=%llu first_diff=%08x\n", names[i],
                   (unsigned long long)diff[i], (unsigned long long)ieee[i],
                   (unsigned long long)ftz[i], (unsigned long long)bad[i], firstdiff[i]);
        return (read != (1ull << 32) || echo || ftz[0] || diff[1] || diff[2] || diff[3]) ? 3 : 0;
    }
}
