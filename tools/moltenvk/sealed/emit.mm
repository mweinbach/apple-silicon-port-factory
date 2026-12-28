// Run the pinned driver's Objective-C string builders at build time. In
// particular the static source includes the shared DXT codec via macros.
#define PF_EMIT_COMMAND_MSL 1
#include "MVKCommandResourceFactory.mm"
#include "MVKWatermarkShaderSource.h"

static void writeFile(NSString* name, NSString* text) {
    NSError* error = nil;
    if (![text writeToFile:name atomically:YES encoding:NSUTF8StringEncoding error:&error]) {
        NSLog(@"Could not emit %@: %@", name, error);
        exit(1);
    }
}

int main() {
    @autoreleasepool {
        static_assert(kMVKClearColorAttachmentCount == 8 && kMVKClearAttachmentDepthIndex == 8);
        writeFile(@"static.metal", _MVKStaticCmdShaderSource);
        writeFile(@"watermark.metal", @(__watermarkShaderSource));
        // Isolate the driver's repeated struct and sampler names. Metal
        // exposes these entries as Scope::name in MTLLibrary.functionNames.
        NSString* include = @"#include <metal_stdlib>\n";
        NSMutableString* source = [NSMutableString stringWithString:include];
        auto emit = [&](NSString* scope, NSString* msl) {
            if (![msl hasPrefix:include]) { abort(); }
            [source appendFormat:@"namespace %@ {\n%@}\n", scope, [msl substringFromIndex:include.length]];
            [msl release];
        };
        emit(@"Single", pfClearVertSource(false));
        emit(@"Layered", pfClearVertSource(true));
        emit(@"Clear", pfClearFragSource());

        // The sealed profile requires MoltenVK's default 1D-as-2D mapping.
        // Cubes reach this factory as 2D arrays. Depth and stencil use nearest.
        for (auto dim : {MTLTextureType2D, MTLTextureType2DArray, MTLTextureType3D}) {
            MVKRPSKeyBlitImg key;
            key.srcMTLTextureType = dim;
            for (bool layered : {false, true}) {
                if (layered && !key.isSrcArrayType()) { continue; }
                auto blit = [&](NSString* type) {
                    emit(pfBlitScope(key, layered, type), pfBlitSource(key, layered, type));
                };
                key.srcAspect = 0;
                for (NSString* type in pfColorTypes()) {
                    key.srcFilter = MTLSamplerMinMagFilterNearest;
                    blit(type);
                    if ([type isEqual:@"float"] || [type isEqual:@"half"]) {
                        key.srcFilter = MTLSamplerMinMagFilterLinear;
                        blit(type);
                    }
                }
                if (dim == MTLTextureType2D || dim == MTLTextureType2DArray) {
                    key.srcFilter = MTLSamplerMinMagFilterNearest;
                    constexpr unsigned depth = VK_IMAGE_ASPECT_DEPTH_BIT, stencil = VK_IMAGE_ASPECT_STENCIL_BIT;
                    for (unsigned aspect : {depth, stencil, depth | stencil}) {
                        key.srcAspect = aspect;
                        blit(@"float");
                    }
                }
            }
        }
        writeFile(@"generated.metal", source);
    }
}
