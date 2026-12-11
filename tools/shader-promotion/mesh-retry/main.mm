// Standalone Metal 4 falsification test. No renderer or game input required.
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <algorithm>
#include <array>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <vector>

static void require(bool good, const char *message, NSError *error = nil) {
    if (good)
        return;
    fprintf(stderr, "FAILED: %s %s\n", message, error ? error.description.UTF8String : "");
    exit(2);
}
static void submit(id<MTL4CommandQueue> queue, id<MTL4CommandBuffer> cb) {
    [cb endCommandBuffer];
    dispatch_semaphore_t done = dispatch_semaphore_create(0);
    __block NSError *failure = nil;
    auto *opts = [MTL4CommitOptions new];
    [opts addFeedbackHandler:^(id<MTL4CommitFeedback> feedback) {
      failure = feedback.error;
      dispatch_semaphore_signal(done);
    }];
    id<MTL4CommandBuffer> buffers[] = {cb};
    [queue commit:buffers count:1 options:opts];
    require(dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 30 * NSEC_PER_SEC)) == 0,
            "GPU timeout");
    require(!failure, "Metal command failed", failure);
}

static const auto VIS = MTL4VisibilityOptionDevice | MTL4VisibilityOptionResourceAlias;
constexpr uint32_t Fill = 0xdbdbdbdbu;
int main(int argc, char **argv) {
    @autoreleasepool {
        require(argc == 2, "validation");
        require(!strcmp(argv[1], "1") || !strcmp(argv[1], "0"), "expected validation 0 or 1");
        bool validated = !strcmp(argv[1], "1");
        id<MTLDevice> d = MTLCreateSystemDefaultDevice();
        require(d && d.hasUnifiedMemory && [d supportsFamily:MTLGPUFamilyApple9],
                "requires an Apple9 or later device with Metal 4");
        printf("device=%s registry=%llu\n", d.name.UTF8String, (unsigned long long)d.registryID);
        NSError *error = nil;
        auto lib = [d newLibraryWithURL:[NSURL fileURLWithPath:@"probe.metallib"] error:&error];
        require(lib, "library", error);
        auto compiler = [d newCompilerWithDescriptor:[MTL4CompilerDescriptor new] error:&error];
        require(compiler, "compiler", error);
        auto fn = [&](NSString *name) {
            auto f = [MTL4LibraryFunctionDescriptor new];
            f.library = lib;
            f.name = name;
            return f;
        };
        auto compute = [&](NSString *name) {
            auto cp = [MTL4ComputePipelineDescriptor new];
            cp.computeFunctionDescriptor = fn(name);
            auto pipeline = [compiler newComputePipelineStateWithDescriptor:cp
                                                        compilerTaskOptions:nil
                                                                      error:&error];
            require(pipeline && pipeline.threadExecutionWidth == 32, "compute", error);
            require((pipeline.shaderValidation == MTLShaderValidationEnabled) == validated,
                    "compute validation");
            return pipeline;
        };
        auto arm = compute(@"pf_arm_retry"), visit = compute(@"pf_visit_flags"),
             decide = compute(@"pf_decide_retry");
        auto mesh = [&](NSString *name) {
            auto desc = [MTL4MeshRenderPipelineDescriptor new];
            desc.meshFunctionDescriptor = fn(@"layers");
            desc.fragmentFunctionDescriptor = fn(name);
            for (unsigned i = 0; i < 5; i++) {
                auto a = desc.colorAttachments[i];
                a.pixelFormat = MTLPixelFormatRGBA8Unorm;
                a.writeMask = MTLColorWriteMaskAll;
                a.blendingState = MTL4BlendStateDisabled;
            }
            desc.rasterizationEnabled = YES;
            desc.maxTotalThreadsPerMeshThreadgroup = 64;
            desc.requiredThreadsPerMeshThreadgroup = MTLSizeMake(64, 1, 1);
            auto p = [compiler newRenderPipelineStateWithDescriptor:desc
                                                compilerTaskOptions:nil
                                                              error:&error];
            require(p && ((p.shaderValidation == MTLShaderValidationEnabled) == validated),
                    "mesh validation", error);
            return p;
        };
        auto keep = mesh(@"normal"), candidate = mesh(@"predict");
        require(keep != candidate, "distinct");
        auto ds = [MTLDepthStencilDescriptor new];
        ds.depthCompareFunction = MTLCompareFunctionEqual;
        ds.depthWriteEnabled = NO;
        auto equal = [d newDepthStencilStateWithDescriptor:ds];
        require(equal, "depth");
        auto queue = [d newMTL4CommandQueue];
        require(queue, "queue");
        auto desc = [MTL4ArgumentTableDescriptor new];
        desc.maxBufferBindCount = 3;
        desc.maxTextureBindCount = 1;
        desc.initializeBindings = YES;
        auto unit = MTLSizeMake(1, 1, 1);
        // Run every case at each extent. Both the CPU reference and the unmodified
        // draw must agree on all five colors and depth, including clipped pixels.
        // 0 normal, 1 wrong last writer, 2 overwritten marker, 3 legitimate
        // marker, 4 missing tile, 5 background collision, 6 no scan, 7 wrong
        // first writer, 8 no prediction, 9 unsupported guest discard.
        size_t passed = 0, restored = 0, suppressed = 0, refused = 0, detected = 0, wordsRead = 0,
               repaired = 0, clipped = 0;
        for (unsigned w : {34u, 64u, 258u, 520u})
            for (unsigned h : {13u, 33u, 79u})
                for (unsigned mode = 0; mode < 10; mode++)
                    @autoreleasepool {
                        const unsigned stride = ((w * 4 + 255) / 256) * 256, plane = stride * h,
                                       nx = (w + 15) / 16, ny = (h + 15) / 16, tiles = nx * ny;
                        auto res = [d newResidencySetWithDescriptor:[MTLResidencySetDescriptor new]
                                                              error:&error];
                        require(res, "residency", error);
                        __attribute__((objc_precise_lifetime)) NSMutableArray *retained =
                            [NSMutableArray array];
                        auto table = [&]() {
                            auto t = [d newArgumentTableWithDescriptor:desc error:&error];
                            require(t, "table", error);
                            [retained addObject:t];
                            return t;
                        };
                        auto buf = [&](size_t size) {
                            auto b = [d newBufferWithLength:size
                                                    options:MTLResourceStorageModeShared];
                            require(b && b.gpuAddress, "buffer");
                            memset(b.contents, 0xdb, size);
                            [res addAllocation:b];
                            [retained addObject:b];
                            return b;
                        };
                        auto cfg = buf(256), args = buf(256), decision = buf(768),
                             parts = buf(512 + tiles * 16), images = buf(18 * plane);
                        uint32_t dims[] = {3, 1, 1}, params[] = {mode, w, h};
                        memcpy(args.contents, dims, sizeof(dims));
                        memcpy(cfg.contents, params, sizeof(params));
                        auto r = static_cast<uint32_t *>(decision.contents) + 64;
                        r[8] = mode == 4;
                        auto pass = [MTL4RenderPassDescriptor new];
                        pass.defaultRasterSampleCount = 1;
                        pass.renderTargetWidth = w;
                        pass.renderTargetHeight = h;
                        NSMutableArray<id<MTLTexture>> *ts = [NSMutableArray array];
                        for (unsigned i = 0; i < 6; i++) {
                            auto td = [MTLTextureDescriptor
                                texture2DDescriptorWithPixelFormat:(i == 5
                                                                        ? MTLPixelFormatDepth32Float
                                                                        : MTLPixelFormatRGBA8Unorm)
                                                             width:w
                                                            height:h
                                                         mipmapped:NO];
                            td.usage = i == 0
                                           ? MTLTextureUsageRenderTarget | MTLTextureUsageShaderRead
                                           : MTLTextureUsageRenderTarget;
                            td.storageMode = MTLStorageModePrivate;
                            auto t = [d newTextureWithDescriptor:td];
                            require(t, "attachment");
                            [ts addObject:t];
                            [res addAllocation:t];
                            if (i == 5) {
                                pass.depthAttachment.texture = t;
                                pass.depthAttachment.clearDepth = 0.5;
                                pass.depthAttachment.storeAction = MTLStoreActionStore;
                            } else {
                                auto a = pass.colorAttachments[i];
                                a.texture = t;
                                a.storeAction = MTLStoreActionStore;
                                a.clearColor = (mode == 5 && i == 0)
                                                   ? MTLClearColorMake(1, 0, 1, 0)
                                                   : MTLClearColorMake(0, 0, 0, 0);
                            }
                        }
                        [res commit];
                        auto audit = table(), draw = table();
                        [draw setAddress:cfg.gpuAddress atIndex:0];
                        [audit setAddress:args.gpuAddress atIndex:0];
                        [audit setAddress:decision.gpuAddress + 256 atIndex:1];
                        [audit setAddress:parts.gpuAddress + 256 atIndex:2];
                        [audit setTexture:ts[0].gpuResourceID atIndex:0];
                        auto cb = [d newCommandBuffer];
                        id<MTL4CommandAllocator> __attribute__((objc_precise_lifetime)) alloc =
                            [d newCommandAllocator];
                        require(cb && alloc, "record");
                        [cb beginCommandBufferWithAllocator:alloc];
                        [cb useResidencySet:res];
                        auto dispatch = [&](id<MTLComputePipelineState> pipeline, MTLSize count,
                                            MTLSize size) {
                            auto e = [cb computeCommandEncoder];
                            require(e, "compute encoder");
                            [e barrierAfterQueueStages:MTLStageAll
                                          beforeStages:MTLStageDispatch
                                     visibilityOptions:VIS];
                            [e setComputePipelineState:pipeline];
                            [e setArgumentTable:audit];
                            [e dispatchThreadgroups:count threadsPerThreadgroup:size];
                            [e barrierAfterStages:MTLStageDispatch
                                beforeQueueStages:MTLStageAll
                                visibilityOptions:VIS];
                            [e endEncoding];
                        };
                        auto render = [&](id<MTLRenderPipelineState> pso, MTLGPUAddress address,
                                          unsigned i) {
                            auto action = i == 2 ? MTLLoadActionLoad : MTLLoadActionClear;
                            for (unsigned j = 0; j < 5; j++)
                                pass.colorAttachments[j].loadAction = action;
                            pass.depthAttachment.loadAction = action;
                            auto enc = [cb renderCommandEncoderWithDescriptor:pass];
                            require(enc, "render");
                            [enc barrierAfterQueueStages:MTLStageAll
                                            beforeStages:MTLStageMesh | MTLStageFragment
                                       visibilityOptions:VIS];
                            [enc setViewport:(MTLViewport){0, 0, double(w), double(h), 0, 1}];
                            [enc setCullMode:MTLCullModeNone];
                            [enc setScissorRect:(MTLScissorRect){2, 1, w - 3, h - 2}];
                            [enc setDepthStencilState:equal];
                            [enc setRenderPipelineState:pso];
                            [enc setArgumentTable:draw
                                         atStages:MTLRenderStageObject | MTLRenderStageMesh |
                                                  MTLRenderStageFragment];
                            [enc drawMeshThreadgroupsWithIndirectBuffer:address
                                            threadsPerObjectThreadgroup:unit
                                              threadsPerMeshThreadgroup:MTLSizeMake(64, 1, 1)];
                            [enc barrierAfterStages:MTLStageMesh | MTLStageFragment
                                  beforeQueueStages:MTLStageAll
                                  visibilityOptions:VIS];
                            [enc endEncoding];
                            auto c = [cb computeCommandEncoder];
                            require(c, "read");
                            [c barrierAfterQueueStages:MTLStageAll
                                          beforeStages:MTLStageBlit
                                     visibilityOptions:VIS];
                            for (unsigned k = 0; k < 6; k++)
                                [c copyFromTexture:ts[k]
                                                 sourceSlice:0
                                                 sourceLevel:0
                                                sourceOrigin:MTLOriginMake(0, 0, 0)
                                                  sourceSize:MTLSizeMake(w, h, 1)
                                                    toBuffer:images
                                           destinationOffset:(6 * i + k) * plane
                                      destinationBytesPerRow:stride
                                    destinationBytesPerImage:plane];
                            [c barrierAfterStages:MTLStageBlit
                                beforeQueueStages:MTLStageAll
                                visibilityOptions:VIS];
                            [c endEncoding];
                        };
                        // Each pass owns its own encoder. In particular, a zero-sized
                        // indirect draw must not suppress the following retry.
                        render(keep, args.gpuAddress, 0);
                        dispatch(arm, unit, unit);
                        render(candidate, args.gpuAddress, 1);
                        if (mode != 6)
                            dispatch(visit, MTLSizeMake(nx, ny, 1), MTLSizeMake(16, 16, 1));
                        dispatch(decide, unit, MTLSizeMake(256, 1, 1));
                        render(keep, decision.gpuAddress + 256, 2);
                        submit(queue, cb);
                        auto guard = [](id<MTLBuffer> b, size_t off, size_t n) {
                            const auto bytes = static_cast<const uint8_t *>(b.contents);
                            for (size_t i = 0; i < b.length; ++i)
                                if (i < off || i >= off + n)
                                    require(bytes[i] == 0xdb, "buffer sentinel");
                        };
                        guard(args, 0, 12);
                        guard(cfg, 0, 12);
                        guard(decision, 256, 36);
                        guard(parts, 256, tiles * 16);
                        require(!memcmp(args.contents, dims, 12) &&
                                    !memcmp(cfg.contents, params, 12),
                                "guest buffers");
                        require(r[8] == unsigned(mode == 4), "withhold flag");
                        constexpr uint32_t red = 0xff0000ff, green = 0xff00ff00, blue = 0xffff0000,
                                           cyan = 0x00ffff00, yellow = 0x0000ffff,
                                           marker = 0x00ff00ff;
                        uint32_t left[] = {red, green, blue, cyan, yellow},
                                 right[] = {mode == 3 ? marker : green, cyan, yellow, blue, red};
                        using Tally = std::array<uint32_t, 4>;
                        std::vector<Tally> totals(tiles);
                        uint32_t altered = 0, unrecovered = 0, expectedLost = 0, markerPixels = 0;
                        auto image = static_cast<const uint32_t *>(images.contents);
                        for (unsigned y = 0; y < h; y++)
                            for (unsigned x = 0; x < stride / 4; x++) {
                                bool active = x >= 2 && x < w - 1 && y >= 1 && y < h - 1,
                                     front = x >= w / 2;
                                bool lost = active && ((mode == 1 && front) ||
                                                       ((mode == 7 || mode == 9) && !front));
                                expectedLost += lost;
                                if (x < w && !active)
                                    ++clipped;
                                for (unsigned k = 0; k < 6; ++k) {
                                    auto col = mode == 5 && k == 0 ? marker : 0u;
                                    if (active && (front || mode != 9))
                                        col = (front ? right : left)[k < 5 ? k : 0];
                                    if (k == 5)
                                        col = 0x3f000000u;
                                    uint32_t want[] = {col, lost && k < 5 ? marker : col,
                                                       mode == 9 && lost && k < 5 ? marker : col};
                                    for (unsigned j = 0; j < 3; j++) {
                                        auto index =
                                            (j * 6 + k) * (plane / 4) + y * (stride / 4) + x;
                                        if (x >= w) {
                                            require(image[index] == Fill, "row guards");
                                            continue;
                                        }
                                        if (image[index] != want[j]) {
                                            fprintf(stderr,
                                                    "case w=%u h=%u mode=%u xy=%u,%u plane=%u "
                                                    "step=%u got=%08x expected=%08x\n",
                                                    w, h, mode, x, y, k, j, image[index], want[j]);
                                            require(false, "raw color/depth word");
                                        }
                                        ++wordsRead;
                                        if (j == 1 && k == 0) {
                                            auto &v = totals[(y / 16) * nx + (x / 16)];
                                            ++v[0];
                                            ++v[image[index] == marker ? 2 : 1];
                                            markerPixels += image[index] == marker;
                                        }
                                        if (j == 1)
                                            altered += image[index] != col;
                                        if (j == 2)
                                            unrecovered += image[index] != col;
                                    }
                                }
                            }
                        require(altered == expectedLost * 5, "five-target error");
                        Tally sum{};
                        auto booked = static_cast<const uint32_t *>(parts.contents) + 64;
                        for (unsigned i = 0; i < tiles; i++) {
                            bool missing = mode == 6 || (mode == 4 && i + 1 == tiles);
                            for (unsigned j = 0; j < 4; j++) {
                                require(booked[i * 4 + j] == (missing ? Fill : totals[i][j]),
                                        "per-tile image counts");
                                sum[j] += missing ? uint32_t(j == 3) : totals[i][j];
                            }
                        }
                        require(!memcmp(r + 4, sum.data(), 16), "GPU reduction");
                        bool retry = markerPixels || mode == 4 || mode == 6;
                        require(retry == (mode != 0 && mode != 2 && mode != 8),
                                "negative coverage");
                        require(r[3] == (retry ? 0x46554c4cu : 0x534b4950u), "decision status");
                        for (int i = 0; i < 3; i++)
                            require(r[i] == (retry ? dims[i] : 0u), "indirect dimensions");
                        if (mode == 9) {
                            // If an original fragment can discard, repeating the draw may
                            // leave the marker behind. Require the negative to reproduce.
                            require(unrecovered == altered && altered,
                                    "guest discard must be refused");
                            ++refused;
                        } else {
                            require(!unrecovered, "strict rerender");
                            ++passed;
                            restored += retry;
                            suppressed += !retry;
                            if (altered) {
                                require(retry, "missed tile");
                                ++detected;
                                repaired += altered;
                            }
                        }
                    }
        require(passed == 108 && restored == 72 && suppressed == 36 && refused == 12 &&
                    detected == 24 && repaired > 0,
                "scope");
        printf("strict=%zu rerun=%zu suppressed=%zu repaired=%zu repairedWords=%zu "
               "discardFailures=%zu totalWords=%zu clipped=%zu\n",
               passed, restored, suppressed, detected, repaired, refused, wordsRead, clipped);
        return 0;
    }
}
