// Exercise explicit endpoints on full and partial mip chains. No game assets.
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <algorithm>
#include <array>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <limits>
#include <vector>

static void require(bool value, const char *what, NSError *err = nil) {
    if (value) return;
    fprintf(stderr, "Failed %s %s\n", what, err ? err.description.UTF8String : "");
    exit(2);
}

namespace {
constexpr unsigned levels = 15, lanes = 128, width = 1u << (levels - 1), height = 4;
constexpr unsigned variants = 36, views = levels * 2 - 1;
constexpr size_t border = 256;
struct Row {
    uint32_t tag[4], first[4], lower[4], last[4], upper[4], previous[4];
};
static_assert(sizeof(Row) == 96);
struct Format {
    MTLPixelFormat metal;
    const char *name;
    unsigned unit;
    bool compressed;
};
constexpr Format formats[] = {
    {MTLPixelFormatRGBA8Unorm, "rgba8", 4, false},
    {MTLPixelFormatRGBA8Unorm_sRGB, "srgb", 4, false},
    {MTLPixelFormatRGBA16Float, "half", 8, false},
    {MTLPixelFormatRGBA32Float, "float", 16, false},
    {MTLPixelFormatBC1_RGBA, "bc1", 8, true},
    {MTLPixelFormatBC1_RGBA_sRGB, "bc1-srgb", 8, true},
};

static void fill(id<MTLTexture> texture, Format format, unsigned mip) {
    unsigned w = width >> mip, h = std::max(1u, height >> mip);
    unsigned pitch = format.compressed ? (w + 3) / 4 : w;
    std::vector<uint8_t> bytes(size_t(pitch) * format.unit * (format.compressed ? 1 : h), 0);
    // The red channel alternates zero and one. The other components vary
    // within and across levels, so a coordinate or mip error is observable.
    for (size_t i = 0; i < bytes.size() / format.unit; ++i) {
        uint8_t *dest = bytes.data() + i * format.unit;
        unsigned r = mip & 1, g = (37 * i + 47 * mip) & 255, b = (71 * i + 17 * mip) & 255;
        if (format.compressed) {
            // All selectors zero. Endpoint zero is a 5:6:5 color.
            uint16_t rgb = (r * 31u << 11) | (g >> 2 << 5) | (b >> 3);
            memcpy(dest, &rgb, sizeof(rgb));
        } else if (format.unit == 4) {
            dest[0] = r * 255;
            dest[1] = g;
            dest[2] = b;
            dest[3] = 255u - b;
        } else if (format.unit == 8) {
            _Float16 values[] = {_Float16(r), _Float16(g / 32.f - 2.f),
                                 _Float16(b / 128.f), _Float16(1.f)};
            memcpy(dest, values, sizeof(values));
        } else {
            float values[] = {float(r), g / 32.f - 2.f, b / 128.f, 1.f};
            memcpy(dest, values, sizeof(values));
        }
    }
    [texture replaceRegion:MTLRegionMake2D(0, 0, w, h) mipmapLevel:mip
                 withBytes:bytes.data() bytesPerRow:pitch * format.unit];
}

static id<MTLSamplerState> sampler(id<MTLDevice> d, unsigned variant, unsigned last) {
    unsigned mode = variant % 3, cap = (variant / 3) % 4, pattern = variant / 12;
    auto s = [MTLSamplerDescriptor new];
    s.minFilter = s.magFilter = mode ? MTLSamplerMinMagFilterLinear : MTLSamplerMinMagFilterNearest;
    s.mipFilter = MTLSamplerMipFilterLinear;
    s.maxAnisotropy = mode == 2 ? 2 : 1;
    s.lodMinClamp = 0;
    s.lodMaxClamp = cap == 0 ? float(last) :
                    cap == 1 ? last + 0.25f :
                    cap == 2 ? std::numeric_limits<float>::max() : last + 1.0f / 64.0f;
    constexpr MTLSamplerAddressMode modes[] = {MTLSamplerAddressModeClampToEdge,
        MTLSamplerAddressModeRepeat, MTLSamplerAddressModeMirrorRepeat};
    if (!pattern) {
        s.sAddressMode = modes[(mode + cap) % 3];
        s.tAddressMode = modes[(mode + 2 * cap) % 3];
    } else {
        // Include all border colors and both orientations of mirror-once.
        constexpr MTLSamplerBorderColor colors[] = {MTLSamplerBorderColorTransparentBlack,
            MTLSamplerBorderColorOpaqueBlack, MTLSamplerBorderColorOpaqueWhite};
        s.borderColor = colors[(mode + cap + pattern) % 3];
        s.sAddressMode = pattern == 1 ? MTLSamplerAddressModeMirrorClampToEdge
                                     : MTLSamplerAddressModeClampToBorderColor;
        s.tAddressMode = pattern == 1 ? MTLSamplerAddressModeClampToBorderColor
                                     : MTLSamplerAddressModeMirrorClampToEdge;
    }
    return [d newSamplerStateWithDescriptor:s];
}

static void verify(id<MTLDevice> d, id<MTLCommandQueue> queue,
                   id<MTLComputePipelineState> pipeline, Format fmt) {
    auto desc = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:fmt.metal
                    width:width height:height mipmapped:YES];
    desc.usage = MTLTextureUsageShaderRead | MTLTextureUsagePixelFormatView;
    desc.storageMode = MTLStorageModeShared;
    auto texture = [d newTextureWithDescriptor:desc];
    require(texture && texture.mipmapLevelCount == levels, "mipmapped texture");
    for (unsigned m = 0; m < levels; ++m) fill(texture, fmt, m);

    constexpr size_t payload = sizeof(Row) * lanes * variants * views;
    auto output = [d newBufferWithLength:payload + border * 2 options:MTLResourceStorageModeShared];
    require(output, "shared output");
    auto bytes = static_cast<uint8_t *>(output.contents);
    memset(bytes, 0xdb, output.length);
    auto cb = [queue commandBuffer];
    auto enc = [cb computeCommandEncoder];
    require(cb && enc, "compute encoder");
    [enc setComputePipelineState:pipeline];
    [enc setBuffer:output offset:border atIndex:0];
    std::vector<std::array<unsigned, 2>> cases;
    for (unsigned span = 1; span <= levels; ++span) {
        // First truncate from the coarse end, then start at a nonzero
        // base and keep the tail. All requested levels are view-relative.
        for (unsigned side = 0; side < (span < levels ? 2u : 1u); ++side) {
            unsigned base = side ? levels - span : 0;
            auto view = [texture newTextureViewWithPixelFormat:fmt.metal textureType:MTLTextureType2D
                                levels:NSMakeRange(base, span) slices:NSMakeRange(0, 1)];
            require(view && view.width == width >> base && view.mipmapLevelCount == span, "view");
            [enc setTexture:view atIndex:0];
            for (unsigned variant = 0; variant < variants; ++variant) {
                auto state = sampler(d, variant, span - 1);
                require(state, "sampler");
                unsigned batch = unsigned(cases.size());
                cases.push_back({base, span});
                [enc setSamplerState:state atIndex:0];
                [enc setBytes:&batch length:sizeof(batch) atIndex:1];
                [enc dispatchThreadgroups:MTLSizeMake(lanes / 32, 1, 1)
                    threadsPerThreadgroup:MTLSizeMake(32, 1, 1)];
            }
        }
    }
    require(cases.size() == views * variants, "batch count");
    [enc endEncoding];
    [cb commit];
    [cb waitUntilCompleted];
    require(cb.status == MTLCommandBufferStatusCompleted && !cb.error, "GPU completion", cb.error);
    for (size_t i = 0; i < border; ++i)
        require(bytes[i] == 0xdb && bytes[payload + border + i] == 0xdb, "guard bytes");
    unsigned mismatch = 0, controls = 0, centers = 0;
    auto red = [](unsigned mip) { return mip & 1u ? 0x3f800000u : 0u; };
    for (unsigned batch = 0; batch < cases.size(); ++batch) {
        auto [base, span] = cases[batch];
        for (unsigned j = 0; j < lanes; ++j) {
            Row r;
            memcpy(&r, bytes + border + (batch * lanes + j) * sizeof(Row), sizeof(Row));
            require(r.tag[0] == batch && r.tag[1] == j && r.tag[2] == span &&
                    r.tag[3] == width >> base, "full output coverage");
            if (j == 0) {
                require(r.first[0] == red(base) && r.last[0] == red(base + span - 1),
                        "independent center sample");
                ++centers;
                if (span > 1) {
                    require(r.previous[0] == red(base + span - 2) && r.previous[0] != r.last[0],
                            "one-level error not detected");
                    ++controls;
                }
            }
            for (unsigned c = 0; c < 4; ++c) {
                if (r.lower[c] == r.first[c] && r.upper[c] == r.last[c]) continue;
                if (++mismatch <= 4)
                    fprintf(stderr, "%s base=%u span=%u sampler=%u lane=%u channel=%u %08x/%08x %08x/%08x\n",
                            fmt.name, base, span, batch % variants, j, c, r.lower[c], r.first[c],
                            r.upper[c], r.last[c]);
            }
        }
    }
    printf("%s batches=%zu lanes=%zu centers=%u wrong_mip=%u mismatch=%u\n", fmt.name,
           cases.size(), lanes * cases.size(), centers, controls, mismatch);
    require(centers == views * variants && controls == (views - 2) * variants &&
            mismatch == 0, "endpoint equivalence");
}
}

int main(int argc, char **argv) {
    @autoreleasepool {
        require(argc == 2 && (!strcmp(argv[1], "0") || !strcmp(argv[1], "1")), "validation mode");
        const bool validated = argv[1][0] == '1';
        auto d = MTLCreateSystemDefaultDevice();
        require(d && d.hasUnifiedMemory && [d supportsFamily:MTLGPUFamilyApple9] &&
                d.supportsBCTextureCompression, "Apple9 or later with BC support");
        NSError *error = nil;
        auto lib = [d newLibraryWithURL:[NSURL fileURLWithPath:@"probe.metallib"] error:&error];
        require(lib, "library", error);
        auto fun = [lib newFunctionWithName:@"check_endpoints"];
        require(fun, "entry");
        auto pso = [d newComputePipelineStateWithFunction:fun error:&error];
        require(pso && pso.maxTotalThreadsPerThreadgroup >= 32, "pipeline", error);
        require((pso.shaderValidation == MTLShaderValidationEnabled) == validated, "shader validation");
        auto queue = [d newCommandQueue];
        require(queue, "queue");
        printf("device=%s validation=%d\n", d.name.UTF8String, validated);
        for (Format fmt : formats) {
            @autoreleasepool {
                verify(d, queue, pso, fmt);
            }
        }
        return 0;
    }
}
