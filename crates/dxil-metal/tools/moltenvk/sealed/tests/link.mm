// Exercise every offline entry on this GPU. These are link checks. The
// separate Vulkan fixture checks bytes on real submissions through the driver.
#import <Metal/Metal.h>
#include <cstdio>
#include <cstdlib>

static void require(bool ok, NSString* name, NSError* error = nil) {
    if (!ok) {
        NSLog(@"Could not link %@: %@", name, error);
        exit(1);
    }
}

static void render(id<MTLDevice> device, MTLRenderPipelineDescriptor* p) {
    NSError* error = nil;
    p.inputPrimitiveTopology = MTLPrimitiveTopologyClassTriangle;
    auto pipeline = [device newRenderPipelineStateWithDescriptor:p error:&error];
    require(pipeline != nil, p.fragmentFunction.name, error);
}

static void attributes(MTLRenderPipelineDescriptor* p, bool watermark) {
    auto v = p.vertexDescriptor;
    NSUInteger slot = watermark ? 1 : 30;
    v.attributes[0].format = MTLVertexFormatFloat2;
    v.attributes[1].format = watermark ? MTLVertexFormatFloat2 : MTLVertexFormatFloat3;
    v.attributes[0].bufferIndex = v.attributes[1].bufferIndex = slot;
    v.attributes[1].offset = watermark ? 8 : 16;
    v.layouts[slot].stride = watermark ? 16 : 32;
}

int main(int argc, char** argv) {
    @autoreleasepool {
        if (argc != 2) return 2;
        auto device = MTLCreateSystemDefaultDevice();
        NSError* error = nil;
        auto url = [NSURL fileURLWithPath:@(argv[1])];
        auto lib = [device newLibraryWithURL:url error:&error];
        require(lib.functionNames.count == 74, @"command inventory", error);
        NSArray* types = @[@"float", @"half", @"short", @"ushort", @"int", @"uint"];
        MTLPixelFormat formats[] = {MTLPixelFormatInvalid, MTLPixelFormatR32Float, MTLPixelFormatR16Float,
            MTLPixelFormatR16Sint, MTLPixelFormatR16Uint, MTLPixelFormatR32Sint, MTLPixelFormatR32Uint};
        unsigned kernels = 0, blits = 0;
        for (NSString* name in lib.functionNames) {
            auto fn = [lib newFunctionWithName:name];
            require(fn != nil, name);
            if (fn.functionType == MTLFunctionTypeKernel) {
                auto p = [MTLComputePipelineDescriptor new];
                p.computeFunction = fn;
                auto pipeline = [device newComputePipelineStateWithDescriptor:p options:MTLPipelineOptionNone
                                                                  reflection:nil error:&error];
                require(pipeline != nil, name, error);
                ++kernels;
            } else if ([name hasPrefix:@"Blit_"]) {
                NSArray* parts = [[name componentsSeparatedByString:@"::"].firstObject componentsSeparatedByString:@"_"];
                require(parts.count == 6, name);
                auto p = [MTLRenderPipelineDescriptor new];
                p.vertexFunction = [lib newFunctionWithName:[parts[4] intValue] ? @"vtxCmdBlitImageLayered" : @"vtxCmdBlitImage"];
                p.fragmentFunction = fn;
                attributes(p, false);
                switch ([parts[2] intValue]) {
                    case 0: {
                        auto index = [types indexOfObject:parts[5]];
                        require(index != NSNotFound, name);
                        p.colorAttachments[0].pixelFormat = formats[index + 1];
                        break;
                    }
                    case 2: p.depthAttachmentPixelFormat = MTLPixelFormatDepth32Float; break;
                    case 4: p.stencilAttachmentPixelFormat = MTLPixelFormatStencil8; break;
                    case 6: p.depthAttachmentPixelFormat = p.stencilAttachmentPixelFormat = MTLPixelFormatDepth32Float_Stencil8; break;
                    default: return 3;
                }
                render(device, p);
                ++blits;
            }
        }
        require(kernels == 26 && blits == 41, @"kernel and blit counts");
        auto watermark = [MTLRenderPipelineDescriptor new];
        watermark.vertexFunction = [lib newFunctionWithName:@"watermarkVertex"];
        watermark.fragmentFunction = [lib newFunctionWithName:@"watermarkFragment"];
        attributes(watermark, true);
        watermark.colorAttachments[0].pixelFormat = MTLPixelFormatBGRA8Unorm;
        watermark.colorAttachments[0].blendingEnabled = YES;
        render(device, watermark);

        // Rotate all seven tags through each slot, plus no color outputs, with
        // each vertex. This covers each field individually and sparse mixes.
        unsigned clears = 0;
        for (NSString* vertex in @[@"Single::vertClear", @"Layered::vertClear"]) {
            for (unsigned rotation = 0; rotation < 8; ++rotation) {
                auto p = [MTLRenderPipelineDescriptor new];
                p.vertexFunction = [lib newFunctionWithName:vertex];
                p.vertexDescriptor.attributes[0].format = MTLVertexFormatFloat4;
                p.vertexDescriptor.attributes[0].bufferIndex = 30;
                p.vertexDescriptor.layouts[30].stride = 16;
                p.depthAttachmentPixelFormat = MTLPixelFormatDepth32Float;
                uint32_t tags[8];
                for (unsigned i = 0; i < 8; ++i) {
                    tags[i] = rotation == 7 ? 0 : (rotation + i) % 7;
                    p.colorAttachments[i].pixelFormat = formats[tags[i]];
                }
                auto fc = [MTLFunctionConstantValues new];
                [fc setConstantValues:tags type:MTLDataTypeUInt withRange:NSMakeRange(0, 8)];
                p.fragmentFunction = [lib newFunctionWithName:@"Clear::fragClear" constantValues:fc error:&error];
                require(p.fragmentFunction != nil, @"clear specialization", error);
                render(device, p);
                ++clears;
            }
        }
        printf("PF_LINK %s kernels=%u blits=%u watermark=1 clears=%u\n",
               device.name.UTF8String, kernels, blits, clears);
    }
}
