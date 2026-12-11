// Two independent indirect mesh grids. Every covered pixel counts both draws.
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <algorithm>
#include <array>
#include <bit>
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
        auto copy = compute(@"route");
        MTLSize one = MTLSizeMake(1, 1, 1);
        const unsigned w = 4, h = 2, stride = 256;
        auto mesh = [&](NSString *stage, NSString *name) {
            auto desc = [MTL4MeshRenderPipelineDescriptor new];
            desc.meshFunctionDescriptor = fn(stage);
            auto opts = [MTL4PipelineOptions new];
            opts.shaderReflection = MTL4ShaderReflectionBindingInfo;
            desc.options = opts;
            desc.fragmentFunctionDescriptor = fn(name);
            auto a = desc.colorAttachments[0];
            a.pixelFormat = MTLPixelFormatRGBA16Float;
            a.writeMask = MTLColorWriteMaskAll;
            a.blendingState = MTL4BlendStateEnabled;
            a.sourceRGBBlendFactor = a.destinationRGBBlendFactor = MTLBlendFactorOne;
            a.sourceAlphaBlendFactor = a.destinationAlphaBlendFactor = MTLBlendFactorOne;
            desc.rasterizationEnabled = YES;
            desc.maxTotalThreadsPerMeshThreadgroup = 32;
            desc.requiredThreadsPerMeshThreadgroup = MTLSizeMake(32, 1, 1);
            auto p = [compiler newRenderPipelineStateWithDescriptor:desc
                                                compilerTaskOptions:nil
                                                              error:&error];
            require(p && ((p.shaderValidation == MTLShaderValidationEnabled) == validated),
                    "mesh validation", error);
            return p;
        };
        auto queue = [d newMTL4CommandQueue];
        require(queue, "queue");
        auto td = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:MTLPixelFormatRGBA16Float
                                                                     width:w
                                                                    height:h
                                                                 mipmapped:NO];
        td.storageMode = MTLStorageModePrivate;
        td.usage = MTLTextureUsageRenderTarget;
        auto target = [d newTextureWithDescriptor:td];
        auto pass = [MTL4RenderPassDescriptor new];
        pass.defaultRasterSampleCount = 1;
        pass.renderTargetWidth = w;
        pass.renderTargetHeight = h;
        auto color = pass.colorAttachments[0];
        color.texture = target;
        color.storeAction = MTLStoreActionStore;
        color.clearColor = MTLClearColorMake(0, 0, 0, 0);
        auto res = [d newResidencySetWithDescriptor:[MTLResidencySetDescriptor new] error:&error];
        require(target && res, "resources", error);
        [res addAllocation:target];
        auto buffer = [&](size_t len) {
            auto p = [d newBufferWithLength:len options:MTLResourceStorageModeShared];
            require(p, "buffer");
            [res addAllocation:p];
            return p;
        };
        auto args = buffer(256);
        auto dest = buffer(1024), other = buffer(1024);
        auto read = buffer(stride * h);
        auto desc = [MTL4ArgumentTableDescriptor new];
        desc.maxBufferBindCount = 3;
        [res commit];
        const auto stages = MTLStageMesh | MTLStageFragment;
        enum Policy { unchanged, rebind, barrier, refresh, split, policies };
        const char *tags[] = {"unchanged", "rebind-table", "mesh-barrier", "refresh-root", "split"};
        struct Counts {
            unsigned cases = 0, wrong = 0, badPixels = 0;
        };
        unsigned total = 0, safe = 0, failed = 0;
        // Verify actual bindings. A declared parameter can be unused and
        // a fragment binding alone says nothing about the mesh stage.
        auto live = [](id<MTLRenderPipelineState> state) {
            auto info = state.reflection;
            require(info, "binding info");
            for (id<MTLBinding> binding in info.meshBindings)
                if (binding.type == MTLBindingTypeBuffer && binding.index == 2 && binding.isUsed)
                    return true;
            return false;
        };
        using Grid = std::array<uint32_t, 6>;
        constexpr Grid inputs[] = {
            {0, 0, 0, 0, 0, 0}, {1, 1, 1, 0, 0, 0}, {0, 0, 0, 1, 1, 1}, {1, 1, 1, 1, 1, 1},
            {1, 0, 1, 2, 1, 1}, {1, 2, 1, 1, 1, 0}, {1, 1, 2, 3, 1, 1}, {2, 1, 1, 1, 1, 1},
        };
        for (unsigned kind = 0; kind < 4; kind++)
            @autoreleasepool {
                NSString *stage =
                    kind == 0 ? @"bound_grid" : (kind == 1 ? @"unused_grid" : @"fixed_grid");
                bool frag = kind == 2;
                auto a = mesh(stage, frag ? @"read_red" : @"red");
                auto b = mesh(stage, frag ? @"read_green" : @"green");
                require(a != b && live(a) == live(b), "pipeline pair");
                bool uses = live(a);
                require(uses == (kind == 0), "unexpected mesh bindings");
                for (unsigned policy = 0; policy < policies; policy++) {
                    Counts counts;
                    bool guarded = policy == split || (policy == refresh && uses);
                    for (unsigned gpu : {0u, 1u})
                        for (unsigned separate : {0u, 1u})
                            for (unsigned same : {0u, 1u})
                                for (const auto &in : inputs)
                                    @autoreleasepool {
                                        unsigned delta = separate ? 256 : 16;
                                        unsigned x = in[0] * in[1] * in[2],
                                                 y = in[3] * in[4] * in[5];
                                        std::array<uint32_t, 64> immutable;
                                        immutable.fill(Fill);
                                        std::copy(in.begin(), in.end(), immutable.begin());
                                        immutable[16] = 1;
                                        memcpy(args.contents, immutable.data(), args.length);
                                        memset(dest.contents, 0xdb, dest.length);
                                        memset(read.contents, 0xdb, read.length);
                                        auto shadow = separate ? other : dest;
                                        memset(other.contents, 0xdb, other.length);
                                        auto expect = std::vector<uint32_t>(dest.length / 4, Fill);
                                        memcpy(&expect[64], in.data(), 12);
                                        expect[67] = 0x54455354;
                                        auto alternate =
                                            std::vector<uint32_t>(other.length / 4, Fill);
                                        auto &e2 = separate ? alternate : expect;
                                        memcpy(&e2[64 + delta / 4], in.data() + 3, 12);
                                        e2[67 + delta / 4] = 0x42554632;
                                        if (!gpu) {
                                            memcpy(dest.contents, expect.data(), dest.length);
                                            memcpy(other.contents, alternate.data(), other.length);
                                        }
                                        auto table = [d newArgumentTableWithDescriptor:desc
                                                                                 error:&error];
                                        require(table, "arguments", error);
                                        [table setAddress:args.gpuAddress atIndex:0];
                                        [table setAddress:dest.gpuAddress + 256 atIndex:1];
                                        [table setAddress:shadow.gpuAddress + 256 + delta
                                                  atIndex:2];
                                        auto draw = [d newArgumentTableWithDescriptor:desc
                                                                                error:&error];
                                        require(draw, "draw table", error);
                                        [draw setAddress:args.gpuAddress + 64 atIndex:2];
                                        auto cb = [d newCommandBuffer];
                                        id<MTL4CommandAllocator> __attribute__((
                                            objc_precise_lifetime)) alloc = [d newCommandAllocator];
                                        require(cb && alloc, "record");
                                        [cb beginCommandBufferWithAllocator:alloc];
                                        [cb useResidencySet:res];
                                        if (gpu) {
                                            auto enc = [cb computeCommandEncoder];
                                            require(enc, "route");
                                            [enc barrierAfterQueueStages:MTLStageAll
                                                            beforeStages:MTLStageDispatch
                                                       visibilityOptions:VIS];
                                            [enc setComputePipelineState:copy];
                                            [enc setArgumentTable:table];
                                            [enc dispatchThreadgroups:one
                                                threadsPerThreadgroup:one];
                                            [enc barrierAfterStages:MTLStageDispatch
                                                  beforeQueueStages:MTLStageAll
                                                  visibilityOptions:VIS];
                                            [enc endEncoding];
                                        }
                                        auto begin = [&](MTLLoadAction load) {
                                            color.loadAction = load;
                                            auto enc = [cb renderCommandEncoderWithDescriptor:pass];
                                            require(enc, "render");
                                            [enc barrierAfterQueueStages:MTLStageAll
                                                            beforeStages:stages
                                                       visibilityOptions:VIS];
                                            [enc setViewport:(MTLViewport){0, 0, double(w),
                                                                           double(h), 0, 1}];
                                            [enc setCullMode:MTLCullModeNone];
                                            return enc;
                                        };
                                        auto end = [&](id<MTL4RenderCommandEncoder> enc) {
                                            [enc barrierAfterStages:stages
                                                  beforeQueueStages:MTLStageAll
                                                  visibilityOptions:VIS];
                                            [enc endEncoding];
                                        };
                                        auto e = begin(MTLLoadActionClear);
                                        for (unsigned i = 0; i < 2; ++i) {
                                            if (i && policy == barrier) {
                                                [e barrierAfterEncoderStages:MTLStageMesh
                                                         beforeEncoderStages:MTLStageMesh
                                                           visibilityOptions:VIS];
                                            } else if (i && policy == split) {
                                                end(e);
                                                e = begin(MTLLoadActionLoad);
                                            }
                                            [e setRenderPipelineState:(i == 0 || same) ? a : b];
                                            if (!i || policy == split || policy == rebind)
                                                [e setArgumentTable:draw
                                                           atStages:MTLRenderStageObject |
                                                                    MTLRenderStageMesh |
                                                                    MTLRenderStageFragment];
                                            if (i && policy == refresh)
                                                [draw setAddress:args.gpuAddress + 64 atIndex:2];
                                            [e drawMeshThreadgroupsWithIndirectBuffer:
                                                    (i ? shadow.gpuAddress : dest.gpuAddress) +
                                                    256 + i * delta
                                                          threadsPerObjectThreadgroup:one
                                                            threadsPerMeshThreadgroup:MTLSizeMake(
                                                                                          32, 1,
                                                                                          1)];
                                        }
                                        end(e);
                                        auto c = [cb computeCommandEncoder];
                                        require(c, "read");
                                        [c barrierAfterQueueStages:MTLStageAll
                                                      beforeStages:MTLStageBlit
                                                 visibilityOptions:VIS];
                                        [c copyFromTexture:target
                                                         sourceSlice:0
                                                         sourceLevel:0
                                                        sourceOrigin:MTLOriginMake(0, 0, 0)
                                                          sourceSize:MTLSizeMake(w, h, 1)
                                                            toBuffer:read
                                                   destinationOffset:0
                                              destinationBytesPerRow:stride
                                            destinationBytesPerImage:stride * h];
                                        [c endEncoding];
                                        submit(queue, cb);
                                        require(memcmp(immutable.data(), args.contents,
                                                       args.length) == 0,
                                                "source");
                                        require(memcmp(expect.data(), dest.contents, dest.length) ==
                                                    0,
                                                "route");
                                        require(memcmp(alternate.data(), other.contents,
                                                       other.length) == 0,
                                                "separate");
                                        uint64_t wanted = 0;
                                        auto halfBits = [](unsigned v) {
                                            return std::bit_cast<uint16_t>(
                                                static_cast<_Float16>(v));
                                        };
                                        std::array<uint16_t, 4> pixel = {
                                            halfBits(x + (same ? y : 0)), halfBits(same ? 0 : y), 0,
                                            halfBits(x + y)};
                                        memcpy(&wanted, pixel.data(), sizeof(wanted));
                                        const auto *p = (const uint64_t *)read.contents;
                                        unsigned bad = 0;
                                        for (unsigned row = 0; row < h; row++)
                                            for (unsigned j = 0; j < stride / 8; j++) {
                                                auto value = p[row * stride / 8 + j];
                                                if (j >= w)
                                                    require(value == 0xdbdbdbdbdbdbdbdbull,
                                                            "row padding");
                                                else
                                                    bad += value != wanted;
                                            }
                                        if (bad && guarded)
                                            fprintf(stderr,
                                                    "wrong guarded draw kind=%u policy=%s gpu=%u "
                                                    "separate=%u same=%u x=%u y=%u pixel0=%016llx "
                                                    "expected=%016llx bad=%u\n",
                                                    kind, tags[policy], gpu, separate, same, x, y,
                                                    p[0], wanted, bad);
                                        counts.cases++;
                                        counts.wrong += bad != 0;
                                        counts.badPixels += bad;
                                    }
                    printf("kind=%u meshBinding=%u policy=%s guarded=%u cases=%u wrong=%u "
                           "badPixels=%u\n",
                           kind, uses, tags[policy], guarded, counts.cases, counts.wrong,
                           counts.badPixels);
                    total += counts.cases;
                    if (guarded) {
                        safe += counts.cases;
                        failed += counts.wrong;
                    }
                }
            }
        printf("cases=%u guarded=%u guardedFailures=%u\n", total, safe, failed);
        require(total == 1280 && safe == 320 && failed == 0, "guarded coverage");
        return 0;
    }
}
