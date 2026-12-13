#import <Foundation/Foundation.h>
#import <Metal/Metal.h>

#include <algorithm>
#include <bit>
#include <initializer_list>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <vector>

using Word = uint32_t;
struct Pixel { Word c[4]; };
struct Sample {
    Pixel plain[4], rows[4], columns[4], scalar[4], upper, clamped, rim[5], pair[4], center[2], inclusive[64];
};
static_assert(sizeof(Sample) == 1488);

static void require(bool ok, const char *why, NSError *err = nil) {
    if (ok) return;
    fprintf(stderr, "%s (%s)\n", why, err ? err.description.UTF8String : "failed");
    exit(2);
}

// Tags are exact binary fractions even for the blue component of
// RG11B10Float. For normalized views the original scalar read is the
// reference, including sRGB decoding and component swizzles.
struct Shape { Word width, height; };
struct Format {
    MTLPixelFormat metal;
    Word channels, bytesPerPixel;
    bool normalized = false;
    Word swizzle = 0;
};

static Word bits(float f) { return std::bit_cast<Word>(f); }

static Word mantissa(Word x, Word y, Word mip, Word c) {
    return (x * 43 + y * 13 + mip * 23 + c * 7) & (c == 2 ? 31u : 63u);
}

static float marker(Format f, Word x, Word y, Word mip, Word c) {
    if (f.metal == MTLPixelFormatRG11B10Float) {
        return 1.f + float(mantissa(x, y, mip, c)) / (c == 2 ? 32.f : 64.f);
    }
    if (f.metal == MTLPixelFormatRGBA16Float) {
        float v = float(1 + ((x + y * 131 + mip * 259 + c * 389) % 2047));
        return (x ^ y ^ c) & 1 ? -v : v;
    }
    return float(2 + x + (y << 8) + (mip << 16) + (c << 20));
}

static Pixel expected(Word w, Word h, Word mip, Word x, Word y, Format f) {
    Pixel r = {{0, 0, 0, bits(1.f)}};
    for (Word c = 0; c < f.channels; ++c)
        r.c[c] = x < w && y < h ? bits(marker(f, x, y, mip, c)) : 0;
    return r;
}

static bool equal(Pixel a, Pixel b) {
    return !std::memcmp(&a, &b, sizeof(a));
}

static void upload(id<MTLTexture> t, Format f, Word mip, Word w, Word h) {
    size_t rowBytes = w * f.bytesPerPixel;
    std::vector<unsigned char> data(rowBytes * h);
    for (Word y = 0; y < h; ++y) {
        for (Word x = 0; x < w; ++x) {
            auto p = data.data() + y * rowBytes + x * f.bytesPerPixel;
            if (f.metal == MTLPixelFormatRG11B10Float) {
                Word r = (15u << 6) | mantissa(x, y, mip, 0);
                Word g = (15u << 6) | mantissa(x, y, mip, 1);
                Word b = (15u << 5) | mantissa(x, y, mip, 2);
                Word rgb = r | (g << 11) | (b << 22);
                std::memcpy(p, &rgb, sizeof(rgb));
                continue;
            }
            for (Word c = 0; c < f.channels; ++c) {
                if (f.normalized) {
                    p[c] = static_cast<unsigned char>((x * 73 + y * 43 + mip * 17 + c * 13) % 253 + 1);
                } else if (f.metal == MTLPixelFormatRGBA16Float) {
                    _Float16 value = marker(f, x, y, mip, c);
                    std::memcpy(p + c * sizeof(value), &value, sizeof(value));
                } else {
                    float value = marker(f, x, y, mip, c);
                    std::memcpy(p + c * sizeof(value), &value, sizeof(value));
                }
            }
        }
    }
    [t replaceRegion:MTLRegionMake2D(0, 0, w, h) mipmapLevel:mip
          withBytes:data.data() bytesPerRow:rowBytes];
}

struct Stats {
    size_t bounds = 0, hostBounds = 0;
    size_t samples = 0, checks = 0, direct = 0, border = 0, views = 0, faults = 0, rim = 0, mismatches[4] = {};
};

static Word neighbor(Word p, Word extent, Word mode) {
    switch (mode) {
        case 0: return p ? p - 1 : 0;
        case 1: return p;
        case 2: return std::min(p + 1, extent);
        default: return std::min(p + 1, extent - 1);
    }
}

static void inspect(const Sample *rows, Word base, Word level, Word w, Word h, Format fmt, Stats &counts) {
    for (Word y = 0; y < h; ++y) {
        for (Word x = 0; x < w; ++x) {
            const Sample *p = rows + 2 * (y * w + x);
            for (Word j = 0; j < 64; ++j) {
                Word sx = neighbor(x + ((j >> 4) & 1), w, j & 3);
                Word sy = neighbor(y + (j >> 5), h, (j >> 2) & 3);
                Pixel ref = p[0].inclusive[j];
                if (!fmt.normalized) {
                    require(equal(ref, expected(w, h, base + level, sx, sy, fmt)), "host bound");
                    ++counts.hostBounds;
                }
                if (!equal(ref, p[1].inclusive[j])) {
                    fprintf(stderr, "origin mismatch base=%u level=%u w=%u h=%u fmt=%lu x=%u y=%u j=%u\n",
                            base, level, w, h, (unsigned long)fmt.metal, x, y, j);
                    require(false, "inclusive coordinates");
                }
                ++counts.bounds;
            }
            for (Word i = 0; i < 5; ++i) {
                const Word sx[] = {x ? x - 1 : 0, x, x + 1, x + 1, x + 1};
                const Word sy[] = {y + 1, y + 1, y ? y - 1 : 0, y, y + 1};
                Pixel a = p[0].rim[i], b = p[1].rim[i];
                if (!fmt.normalized)
                    require(equal(a, expected(w, h, base + level, sx[i], sy[i], fmt)), "host edge");
                for (Word c = 0; c < 4; ++c) if (a.c[c] != b.c[c]) {
                    if (!counts.mismatches[c]) fprintf(stderr,
                        "border mismatch fmt=%lu swizzle=%u base=%u mip=%u x=%u y=%u i=%u c=%u expected=%08x got=%08x\n",
                        (unsigned long)fmt.metal, fmt.swizzle, base, level, x, y, i, c, a.c[c], b.c[c]);
                    ++counts.mismatches[c];
                }
                ++counts.rim;
                if (i < 4) {
                    require(equal(a, p[1].pair[i]), "asymmetric pair");
                    ++counts.rim;
                }
                if (i == 1 || i == 3) {
                    require(equal(a, p[1].center[i / 2]), "axial border");
                    ++counts.rim;
                }
            }
            for (int k : {0,-1}) {
                const Sample &s = rows[2 * (y * w + x) + size_t(-k)];
                ++counts.samples;
                for (Word i = 0; i < 4; ++i) {
                    Word sx = std::clamp(int(x) + k + int(i % 2), 0, int(w) - 1);
                    Word sy = std::clamp(int(y) + k + int(i / 2), 0, int(h) - 1);
                    Pixel ref = s.plain[i];
                    if (!fmt.normalized) {
                        require(equal(ref, expected(w, h, base + level, sx, sy, fmt)), "host pixel");
                        ++counts.direct;
                    }
                    for (auto alternative : {s.rows[i], s.columns[i], s.scalar[i]}) {
                        if (!equal(ref, alternative)) {
                            if (!counts.faults) fprintf(stderr, "pair mismatch base=%u mip=%u x=%u y=%u k=%d i=%u expected=%08x got=%08x\n",
                                base, level, x, y, k, i, ref.c[0], alternative.c[0]);
                            ++counts.faults;
                        }
                        ++counts.checks;
                    }
                }
                if (!fmt.normalized) {
                    require(equal(s.upper, expected(w, h, base + level, x + 1, y + 1, fmt)), "upper read");
                }
                bool edge = x + 1 == w || y + 1 == h;
                require(edge == !equal(s.upper, s.clamped), "upper edge sensitivity");
                counts.border += edge;
            }
        }
    }
}

static void run(bool validate) {
    NSError *error = nil;
    auto device = MTLCreateSystemDefaultDevice();
    require(device != nil, "Metal device");
    printf("device=%s\n", device.name.UTF8String);
    auto queue = [device newCommandQueue];
    auto url = [NSURL fileURLWithPath:@"macosx.metallib"];
    auto library = [device newLibraryWithURL:url error:&error];
    require(queue && library, "load probe", error);
    auto desc = [MTLComputePipelineDescriptor new];
    desc.computeFunction = [library newFunctionWithName:@"verify_taps"];
    require(desc.computeFunction != nil, "function");
    auto mode = validate ? MTLShaderValidationEnabled : MTLShaderValidationDisabled;
    desc.shaderValidation = mode;
    auto pipeline = [device newComputePipelineStateWithDescriptor:desc options:MTLPipelineOptionNone reflection:nil error:&error];
    require(pipeline && pipeline.shaderValidation == mode, "pipeline validation", error);
    require(pipeline.maxTotalThreadsPerThreadgroup >= 64, "workgroup");
    constexpr Shape shapes[] = {{1, 1},{2, 2},{7, 11},{64, 64},{65, 63},{128, 128}};
    constexpr Format formats[] = {
        {MTLPixelFormatRGBA32Float, 4, 16},
        {MTLPixelFormatR32Float, 1, 4},
        {MTLPixelFormatRGBA16Float, 4, 8},
        {MTLPixelFormatRG11B10Float, 3, 4},
        {MTLPixelFormatRGBA8Unorm, 4, 4, true},
        {MTLPixelFormatRGBA8Unorm_sRGB, 4, 4, true},
        {MTLPixelFormatRGBA8Unorm, 4, 4, true, 1},
        {MTLPixelFormatRGBA8Unorm, 4, 4, true, 2},
        {MTLPixelFormatR8Unorm, 1, 1, true, 3},
    };
    Stats stats;
    for (auto shape : shapes) for (auto fmt : formats) @autoreleasepool {
        auto td = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:fmt.metal
                    width:shape.width height:shape.height mipmapped:YES];
        td.storageMode = MTLStorageModeShared;
        td.usage = MTLTextureUsagePixelFormatView | MTLTextureUsageShaderRead;
        auto texture = [device newTextureWithDescriptor:td];
        require(texture != nil, "texture");
        Word levels = Word(texture.mipmapLevelCount);
        for (Word m = 0; m < levels; ++m)
            upload(texture, fmt, m, std::max(shape.width >> m, 1u), std::max(shape.height >> m, 1u));
        for (Word base = 0; base < levels; ++base) @autoreleasepool {
            Word span = base && levels - base > 1 ? levels - base - 1 : levels - base;
            auto channels = MTLTextureSwizzleChannelsDefault;
            if (fmt.swizzle == 1) {
                channels = MTLTextureSwizzleChannelsMake(MTLTextureSwizzleBlue, MTLTextureSwizzleRed,
                                                          MTLTextureSwizzleGreen, MTLTextureSwizzleOne);
            } else if (fmt.swizzle == 2) {
                channels = MTLTextureSwizzleChannelsMake(MTLTextureSwizzleOne, MTLTextureSwizzleAlpha,
                                                          MTLTextureSwizzleBlue, MTLTextureSwizzleZero);
            } else if (fmt.swizzle == 3) {
                channels = MTLTextureSwizzleChannelsMake(MTLTextureSwizzleAlpha, MTLTextureSwizzleRed,
                                                          MTLTextureSwizzleOne, MTLTextureSwizzleRed);
            }
            auto view = [texture newTextureViewWithPixelFormat:fmt.metal textureType:MTLTextureType2D
                        levels:NSMakeRange(base, span) slices:NSMakeRange(0, 1) swizzle:channels];
            require(view && view.mipmapLevelCount == span, "partial view");
            ++stats.views;
            size_t total = 0;
            for (Word m = 0; m < span; ++m)
                total += 2 * std::max(shape.width >> (base + m), 1u) * std::max(shape.height >> (base + m), 1u);
            auto target = [device newBufferWithLength:(total + 2) * sizeof(Sample) options:MTLResourceStorageModeShared];
            require(target != nil, "target");
            memset(target.contents, 0xee, target.length);
            auto command = [queue commandBuffer];
            auto encoder = [command computeCommandEncoder];
            require(command && encoder, "encoder");
            [encoder setComputePipelineState:pipeline];
            [encoder setTexture:view atIndex:0];
            size_t offset = 1;
            for (Word m = 0; m < span; ++m) {
                Word w = std::max(shape.width >> (base + m), 1u), h = std::max(shape.height >> (base + m), 1u);
                [encoder setBuffer:target offset:offset * sizeof(Sample) atIndex:0];
                [encoder setBytes:&m length:sizeof(m) atIndex:1];
                [encoder dispatchThreads:MTLSizeMake(w, h, 1) threadsPerThreadgroup:MTLSizeMake(8, 8, 1)];
                offset += 2 * w * h;
            }
            [encoder endEncoding];
            [command commit];
            [command waitUntilCompleted];
            require(command.status == MTLCommandBufferStatusCompleted, "execution", command.error);
            auto rows = static_cast<const Sample *>(target.contents);
            Sample untouched;
            memset(&untouched, 0xee, sizeof(untouched));
            require(!memcmp(rows, &untouched, sizeof(untouched)) && !memcmp(rows + offset, &untouched, sizeof(untouched)), "guard");
            offset = 1;
            for (Word m = 0; m < span; ++m) {
                Word w = std::max(shape.width >> (base + m), 1u), h = std::max(shape.height >> (base + m), 1u);
                inspect(rows + offset, base, m, w, h, fmt, stats);
                offset += 2 * w * h;
            }
            require(offset == total + 1, "offset");
        }
    }
    printf("views=%zu stencils=%zu check=%zu direct=%zu upper=%zu faults=%zu\n",
            stats.views, stats.samples, stats.checks, stats.direct, stats.border, stats.faults);
    printf("bounds=%zu cpu=%zu\n", stats.bounds, stats.hostBounds);
    printf("rim=%zu differing=%zu,%zu,%zu,%zu\n", stats.rim, stats.mismatches[0],
           stats.mismatches[1], stats.mismatches[2], stats.mismatches[3]);
    require(stats.direct && stats.border && !stats.faults, "block reads");
    for (auto n : stats.mismatches) require(!n, "border reads");
}
int main(int argc, char **argv) {
    require(argc == 2 && (!strcmp(argv[1], "0") || !strcmp(argv[1], "1")), "validation mode");
    @autoreleasepool { run(argv[1][0] == '1'); }
}
