#import <Foundation/Foundation.h>
#import <Metal/Metal.h>

#include <algorithm>
#include <array>
#include <bit>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <vector>

using Word = uint32_t;
using Vector = std::array<Word, 4>;
struct Output {
    Vector pixel, row0, row1, column0, column1, base, implicit, echo;
};
static_assert(sizeof(Output) == 8 * 16);

static void require(bool ok, const char* label, NSError* error = nil) {
    if (!ok) {
        fprintf(stderr, "%s (%s)\n", label, error ? error.description.UTF8String : "failed");
        exit(1);
    }
}

// Six bits per coordinate, three bits each for the physical mip and face.
// Only positive finite normal values are used. Encode a unique RGB triple.
static Word encode(Word x, Word y, Word face, Word mip) {
    const Word id = (face << 15) | (mip << 12) | (y << 6) | x;
    return (0x300u + (id & 255)) |
           ((0x300u + ((id >> 8) & 255)) << 11) |
           ((0x180u + (id >> 16)) << 22);
}

static Vector reference(Word x, Word y, Word face, Word mip) {
    const Word packed = encode(x, y, face, mip);
    auto decode = [](Word value, int bits) {
        const Word unit = 1u << bits;
        const int exponent = int((value >> bits) & 31) - 15;
        return std::bit_cast<Word>(std::ldexp(float(unit + (value & (unit - 1))), exponent - bits));
    };
    return {decode(packed, 6), decode(packed >> 11, 6), decode(packed >> 22, 5), 0x3f800000};
}

constexpr Word width = 64, levels = 7;
constexpr size_t guard = 256, capacity = width * width * 6;
constexpr unsigned char poison = 0xb7;

static id<MTLTexture> make_cube(id<MTLDevice> device) {
    auto d = [MTLTextureDescriptor textureCubeDescriptorWithPixelFormat:MTLPixelFormatRG11B10Float
                                                                  size:width mipmapped:YES];
    d.usage = MTLTextureUsageShaderRead | MTLTextureUsagePixelFormatView;
    d.storageMode = MTLStorageModeShared;
    auto cube = [device newTextureWithDescriptor:d];
    require(cube && cube.mipmapLevelCount == levels, "cube allocation");
    std::vector<Word> data(width * width);
    for (Word mip = 0; mip < levels; ++mip) {
        const Word n = width >> mip;
        for (Word face = 0; face < 6; ++face) {
            for (Word y = 0; y < n; ++y)
                for (Word x = 0; x < n; ++x)
                    data[y * n + x] = encode(x, y, face, mip);
            [cube replaceRegion:MTLRegionMake2D(0, 0, n, n) mipmapLevel:mip slice:face
                      withBytes:data.data() bytesPerRow:4*n bytesPerImage:4*n*n];
        }
    }
    return cube;
}

struct Probe {
    id<MTLDevice> device;
    id<MTLCommandQueue> queue;
    id<MTLComputePipelineState> pipeline;
    id<MTLBuffer> input, output;

    size_t mismatches = 0;
    size_t implicit_mismatches = 0;
    size_t positions = 0;

    Probe(bool validation, NSString* kernel) {
        device = MTLCreateSystemDefaultDevice();
        require(device != nil, "default device");
        printf("device=%s\n", device.name.UTF8String);
        queue = [device newCommandQueue];
        NSError* error = nil;
        auto url = [NSURL fileURLWithPath:@"macosx.metallib"];
        auto lib = [device newLibraryWithURL:url error:&error];
        require(queue && lib, "queue and library", error);
        auto d = [MTLComputePipelineDescriptor new];
        d.computeFunction = [lib newFunctionWithName:kernel];
        require(d.computeFunction != nil, "cube read kernel");
        d.shaderValidation = validation ? MTLShaderValidationEnabled : MTLShaderValidationDisabled;
        pipeline = [device newComputePipelineStateWithDescriptor:d options:MTLPipelineOptionNone
                                                     reflection:nil error:&error];
        require(pipeline && pipeline.shaderValidation == d.shaderValidation, "validated pipeline", error);
        input = [device newBufferWithLength:capacity*sizeof(Vector) + 2*guard
                                   options:MTLResourceStorageModeShared];
        output = [device newBufferWithLength:capacity*sizeof(Output) + 2*guard
                                    options:MTLResourceStorageModeShared];
        require(input && output, "shared buffers");
    }

    template<class Row>
    const unsigned char* dispatch(id<MTLTexture> view, const std::vector<Vector>& requests,
                                  NSUInteger threads) {
        static_assert(sizeof(Row) <= sizeof(Output));
        const size_t count = requests.size();
        require(pipeline.maxTotalThreadsPerThreadgroup >= threads, "threadgroup size");
        require(count && count <= capacity, "dispatch size");
        auto in = static_cast<unsigned char*>(input.contents);
        auto out = static_cast<unsigned char*>(output.contents);
        memset(in, poison, input.length);
        memset(out, poison, output.length);
        memcpy(in + guard, requests.data(), count * sizeof(Vector));
        auto cb = [queue commandBuffer];
        auto enc = [cb computeCommandEncoder];
        require(cb && enc, "command encoder");
        [enc setComputePipelineState:pipeline];
        [enc setTexture:view atIndex:0];
        [enc setBuffer:input offset:guard atIndex:0];
        [enc setBuffer:output offset:guard atIndex:1];
        [enc dispatchThreads:MTLSizeMake(count, 1, 1) threadsPerThreadgroup:MTLSizeMake(threads, 1, 1)];
        [enc endEncoding];
        [cb commit];
        [cb waitUntilCompleted];
        require(cb.status == MTLCommandBufferStatusCompleted && !cb.error, "dispatch", cb.error);
        require(!memcmp(in + guard, requests.data(), count * sizeof(Vector)), "modified requests");
        for (size_t i = 0; i < guard; ++i)
            require(in[i] == poison && out[i] == poison &&
                    in[guard + count*sizeof(Vector) + i] == poison &&
                    out[guard + count*sizeof(Row) + i] == poison, "buffer guard");
        return out + guard;
    }

    void run(id<MTLTexture> view, Word first, Word mip) {
        const Word n = width >> (first + mip);
        std::vector<Vector> requests;
        for (Word face = 0; face < 6; ++face)
            for (Word y = 0; y < n; ++y)
                for (Word x = 0; x < n; ++x)
                    requests.push_back({x, y, face, mip});
        const size_t count = requests.size();
        const auto out = dispatch<Output>(view, requests, 128);

        size_t explicit_errors = 0, implicit_errors = 0, implicit_base = 0, swapped = 0, wrong_mip = 0;
        for (size_t i = 0; i < count; ++i) {
            Output result;
            memcpy(&result, out + i*sizeof(Output), sizeof(result));
            require(result.echo == requests[i], "request echo");
            const auto [x, y, face, level] = requests[i];
            const auto pixel = reference(x, y, face, first + level);
            const auto right = reference(std::min(x + 1, n - 1), y, face, first + level);
            const auto down = reference(x, std::min(y + 1, n - 1), face, first + level);
            const auto base = reference(x, y, face, first);
            require(result.pixel == pixel && result.base == base, "scalar read");
            explicit_errors += result.row0 != pixel || result.row1 != right ||
                               result.column0 != pixel || result.column1 != down;
            implicit_errors += result.implicit != pixel;
            implicit_base += result.implicit == base;
            swapped += x + 1 < n && result.row1 != pixel;
            swapped += y + 1 < n && result.column1 != pixel;
            wrong_mip += result.base != pixel;
        }
        printf("first=%u level=%u positions=%zu errors=%zu swapped=%zu wrong_mip=%zu "
               "implicit_errors=%zu implicit_base=%zu\n", first, mip, count, explicit_errors,
               swapped, wrong_mip, implicit_errors, implicit_base);
        mismatches += explicit_errors;
        implicit_mismatches += implicit_errors;
        positions += count;
        require(swapped == 12 * n * (n - 1), "swapped component control");
        require(wrong_mip == (mip ? count : 0), "base mip control");
    }
};

#include "cells.hpp"

int main(int argc, char** argv) {
    @autoreleasepool {
        require(argc == 3 && (!strcmp(argv[1], "0") || !strcmp(argv[1], "1")), "validation mode");
        const bool hardware = !strcmp(argv[2], "--hardware-clamp");
        const bool implicit = !strcmp(argv[2], "--implicit-mip");
        const bool cells = !strcmp(argv[2], "--cells");
        require(hardware || implicit || cells || !strcmp(argv[2], "--guarded"), "comparison");
        NSString* name = cells ? @"cube_cells" : hardware ? @"hardware_clamp" : @"guarded_pairs";
        Probe probe(argv[1][0] == '1', name);
        auto original = make_cube(probe.device);
        for (Word first : {0u, 1u, 3u, 6u}) {
            auto view = first == 0 ? original :
                [original newTextureViewWithPixelFormat:original.pixelFormat textureType:MTLTextureTypeCube
                                                 levels:NSMakeRange(first, levels - first)
                                                 slices:NSMakeRange(0, 6)];
            require(view && view.width == (width >> first) &&
                    view.mipmapLevelCount == levels - first, "mip view");
            if (cells) {
                check_cells(probe, view, first);
            } else {
                for (Word mip = 0; mip < levels - first; ++mip)
                    probe.run(view, first, mip);
            }
        }
        printf("mode=%s positions=%zu explicit_errors=%zu implicit_errors=%zu\n", argv[2],
               probe.positions, probe.mismatches, probe.implicit_mismatches);
        if (probe.mismatches || (implicit && probe.implicit_mismatches)) return 3;
        puts("complete");
    }
}
