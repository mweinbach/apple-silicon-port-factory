// Included only by the optional 1.4.0 command factory and its offline emitter.
// Both sides use MoltenVK's format classifier and the same specialization IDs.
static NSArray<NSString*>* pfColorTypes() {
    return @[@"float", @"half", @"short", @"ushort", @"int", @"uint"];
}

static NSString* pfBlitScope(MVKRPSKeyBlitImg& key, bool layered, NSString* type) {
    // Only arrays reference the layer. Stencil-only source never uses type.
    return [NSString stringWithFormat:@"Blit_%u_%u_%u_%u_%@",
            unsigned(key.srcMTLTextureType), unsigned(key.srcAspect),
            unsigned(key.srcFilter == MTLSamplerMinMagFilterLinear),
            unsigned(layered && key.isSrcArrayType()),
            key.srcAspect == VK_IMAGE_ASPECT_STENCIL_BIT ? @"float" : type];
}

#ifndef PF_EMIT_COMMAND_MSL
#include "PFCommandLibrary.inc"

// Host-side capability probe, deliberately outside the guest proc tables.
extern "C" MVK_PUBLIC_SYMBOL uint32_t portSealedUtilitiesMVK1(void);
extern "C" MVK_PUBLIC_SYMBOL uint32_t portSealedUtilitiesMVK1(void) { return 1; }

void MVKCommandResourceFactory::initMTLLibrary() {
    @autoreleasepool {
        auto opts = getDevice()->getMTLCompileOptions();
        if (![getMTLDevice() supportsFamily:MTLGPUFamilyApple1] ||
            !getMetalFeatures().nativeTextureSwizzle || !getMVKConfig().texture1DAs2D ||
            opts.languageVersion != MTLLanguageVersion4_0 ||
            opts.mathMode != MTLMathModeFast ||
            opts.mathFloatingPointFunctions != MTLMathFloatingPointFunctionsFast ||
            opts.optimizationLevel != MTLLibraryOptimizationLevelDefault ||
            opts.preserveInvariance || opts.preprocessorMacros.count) {
            _device->setConfigurationResult(reportError(VK_ERROR_INITIALIZATION_FAILED,
                "Sealed commands require an Apple GPU, native swizzle, 1D-as-2D and MSL 4.0 fast math."));
            return;
        }
        // Copy into dispatch-owned storage, just like the direct module path.
        auto data = dispatch_data_create(pfCommandBytes, sizeof(pfCommandBytes), nullptr,
                                         DISPATCH_DATA_DESTRUCTOR_DEFAULT);
        NSError* err = nil;
        auto start = getPerformanceTimestamp();
        _mtlLibrary = [getMTLDevice() newLibraryWithData:data error:&err];
        addPerformanceInterval(getPerformanceStats().shaderCompilation.mslLoad, start);
        [data release];
        if (!_mtlLibrary) {
            _device->setConfigurationResult(reportError(VK_ERROR_INITIALIZATION_FAILED,
                "Could not load sealed commands: %s", err.localizedDescription.UTF8String));
            return;
        }
        NSSet* names = [NSSet setWithArray:_mtlLibrary.functionNames];
        for (NSString* name in pfCommandNames()) {
            if (![names containsObject:name]) {
                _device->setConfigurationResult(reportError(VK_ERROR_INITIALIZATION_FAILED,
                    "Missing sealed command function %s.", name.UTF8String));
                return;
            }
        }
        MVKLogInfo("Loaded sealed command library (%lu functions, macOS 26, MSL 4.0).",
                   (unsigned long)names.count);
    }
}

id<MTLFunction> MVKCommandResourceFactory::newBlitFragFunction(MVKRPSKeyBlitImg& key) {
    bool layered = key.dstSampleCount > 1 ? getMetalFeatures().multisampleLayeredRendering
                                          : getMetalFeatures().layeredRendering;
    auto scope = pfBlitScope(key, layered, getMTLFormatTypeString(key.getSrcMTLPixelFormat()));
    auto name = [scope stringByAppendingString:@"::fragCmdBlitImage"];
    auto fn = newFunctionNamed(name.UTF8String);
    if (!fn) { reportError(VK_ERROR_DEVICE_LOST, "Missing sealed blit %s.", name.UTF8String); }
    return fn;
}

id<MTLFunction> MVKCommandResourceFactory::newClearVertFunction(MVKRPSKeyClearAtt& key) {
    auto name = key.isLayeredRenderingEnabled() ? "Layered::vertClear" : "Single::vertClear";
    auto fn = newFunctionNamed(name);
    if (!fn) { reportError(VK_ERROR_DEVICE_LOST, "Missing sealed clear %s.", name); }
    return fn;
}

id<MTLFunction> MVKCommandResourceFactory::newClearFragFunction(MVKRPSKeyClearAtt& key) {
    @autoreleasepool {
        // Zero disables the output, including its read and conversion. Preserve
        // holes and the original per-attachment conversion for every used slot.
        uint32_t formats[kMVKClearColorAttachmentCount] = {};
        for (uint32_t i = 0; i < kMVKClearColorAttachmentCount; ++i) {
            if (!key.isAttachmentUsed(i)) { continue; }
            auto type = getMTLFormatTypeString((MTLPixelFormat)key.attachmentMTLPixelFormats[i]);
            auto idx = [pfColorTypes() indexOfObject:type];
            if (idx == NSNotFound) {
                reportError(VK_ERROR_DEVICE_LOST, "Unknown sealed clear type %s.", type.UTF8String);
                return nil;
            }
            formats[i] = uint32_t(idx + 1);
        }
        auto constants = [[MTLFunctionConstantValues new] autorelease];
        [constants setConstantValues:formats type:MTLDataTypeUInt
                          withRange:NSMakeRange(0, kMVKClearColorAttachmentCount)];
        NSError* err = nil;
        auto start = getPerformanceTimestamp();
        auto fn = [_mtlLibrary newFunctionWithName:@"Clear::fragClear" constantValues:constants error:&err];
        addPerformanceInterval(getPerformanceStats().shaderCompilation.functionSpecialization, start);
        if (!fn) {
            reportError(VK_ERROR_DEVICE_LOST, "Could not specialize sealed clear: %s.",
                        err.localizedDescription.UTF8String);
        }
        return fn;
    }
}
#endif
