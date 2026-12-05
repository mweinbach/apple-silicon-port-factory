// Test-only observer for the public MTLDevice API in our local test process.
// Log calls before forwarding unchanged, independently of MoltenVK's timers.
// The reference run must exercise both source selectors and the sealed run
// must exercise the data selector. Never package this test library.
#import <Metal/Metal.h>
#import <objc/runtime.h>
#include <CommonCrypto/CommonDigest.h>
#include <cstdio>
#include <cstdlib>

static id (*load)(id, SEL, dispatch_data_t, NSError**);
static id (*compile)(id, SEL, NSString*, MTLCompileOptions*, NSError**);
static void (*compileAsync)(id, SEL, NSString*, MTLCompileOptions*, MTLNewLibraryCompletionHandler);
static id (*render)(id, SEL, MTLRenderPipelineDescriptor*, NSError**);

static id observeLoad(id d, SEL sel, dispatch_data_t bytes, NSError** error) {
    fprintf(stderr, "PF_METAL data %zu\n", dispatch_data_get_size(bytes));
    return load(d, sel, bytes, error);
}

static id observeCompile(id d, SEL sel, NSString* s, MTLCompileOptions* opts, NSError** error) {
    // The ordinary driver's synchronous utility sources are an independent
    // oracle for the emitter. Retain only a digest, never the source.
    NSData* data = [s dataUsingEncoding:NSUTF8StringEncoding];
    if (!data || data.length > UINT32_MAX) { abort(); }
    unsigned char digest[CC_SHA256_DIGEST_LENGTH];
    CC_SHA256(data.bytes, (CC_LONG)data.length, digest);
    char hex[2 * sizeof(digest) + 1];
    for (size_t i = 0; i < sizeof(digest); ++i) {
        snprintf(hex + 2 * i, 3, "%02x", digest[i]);
    }
    fprintf(stderr, "PF_METAL source sync %s\n", hex);
    return compile(d, sel, s, opts, error);
}

static void observeAsync(id d, SEL sel, NSString* s, MTLCompileOptions* opts,
                         MTLNewLibraryCompletionHandler handler) {
    fputs("PF_METAL source async\n", stderr);
    compileAsync(d, sel, s, opts, handler);
}

// The optional watermark makes its own synchronous pipeline outside
// MoltenVK's pipelineCompile timer. Count that work separately.
static id observeRender(id d, SEL sel, MTLRenderPipelineDescriptor* p, NSError** error) {
    fprintf(stderr, "PF_METAL sync render %s %s\n", p.vertexFunction.name.UTF8String ?: "(none)",
            p.fragmentFunction.name.UTF8String ?: "(none)");
    return render(d, sel, p, error);
}

template<typename F>
static void observe(Class cls, SEL sel, F& original, F observer) {
    Method method = class_getInstanceMethod(cls, sel);
    if (!method) { abort(); }
    original = reinterpret_cast<F>(method_getImplementation(method));
    method_setImplementation(method, reinterpret_cast<IMP>(observer));
}

__attribute__((constructor)) static void start() {
    @autoreleasepool {
        id<MTLDevice> device = MTLCreateSystemDefaultDevice();
        if (!device) { abort(); }
        Class cls = object_getClass(device);
        observe(cls, @selector(newLibraryWithData:error:), load, observeLoad);
        observe(cls, @selector(newLibraryWithSource:options:error:), compile, observeCompile);
        observe(cls, @selector(newLibraryWithSource:options:completionHandler:), compileAsync, observeAsync);
        observe(cls, @selector(newRenderPipelineStateWithDescriptor:error:), render, observeRender);
        fprintf(stderr, "PF_METAL observing %s\n", device.name.UTF8String);
        [device release];
    }
}
