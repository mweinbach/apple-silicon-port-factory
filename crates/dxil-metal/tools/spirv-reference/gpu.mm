// Metal 4 test driver. Only the small, explicit fixtures in verify.py are
// dispatched. Pipeline surveys never infer a dispatch from shader reflection.
#import <Foundation/Foundation.h>
#import <Metal/Metal.h>
#include <stdexcept>
#include <vector>

struct Rejected : std::runtime_error {
    using std::runtime_error::runtime_error;
};

static void require(bool ok, const char *what, NSError *error = nil) {
    if (!ok)
        throw std::runtime_error(std::string(what) + (error ? ": " + std::string(error.description.UTF8String) : ""));
}

static id<MTLLibrary> library(id<MTLDevice> device, NSDictionary *spec) {
    NSError *e = nil;
    auto lib = [device newLibraryWithURL:[NSURL fileURLWithPath:spec[@"file"]] error:&e];
    require(lib != nil, "load library", e);
    return lib;
}

static MTL4LibraryFunctionDescriptor *function(id<MTLDevice> device, NSDictionary *spec) {
    MTL4LibraryFunctionDescriptor *f = [MTL4LibraryFunctionDescriptor new];
    f.library = library(device, spec);
    f.name = spec[@"entry"];
    if (![f.library.functionNames containsObject:f.name])
        throw Rejected("missing Metal entry");
    return f;
}

// Small typed subset of d3d12-metal's format table for linkage probes.
// Keep holes and reject unknown formats. No substitute render targets.
static MTLPixelFormat colorFormat(unsigned dxgi) {
    switch (dxgi) {
        case 0: return MTLPixelFormatInvalid;
        case 2: return MTLPixelFormatRGBA32Float;
        case 10: return MTLPixelFormatRGBA16Float;
        case 17: return MTLPixelFormatRG32Uint;
        case 24: return MTLPixelFormatRGB10A2Unorm;
        case 26: return MTLPixelFormatRG11B10Float;
        case 28: return MTLPixelFormatRGBA8Unorm;
        case 29: return MTLPixelFormatRGBA8Unorm_sRGB;
        case 34: return MTLPixelFormatRG16Float;
        case 36: return MTLPixelFormatRG16Uint;
        case 41: return MTLPixelFormatR32Float;
        case 42: return MTLPixelFormatR32Uint;
        case 49: return MTLPixelFormatRG8Unorm;
        case 54: return MTLPixelFormatR16Float;
        case 56: return MTLPixelFormatR16Unorm;
        case 57: return MTLPixelFormatR16Uint;
        case 61: return MTLPixelFormatR8Unorm;
        case 65: return MTLPixelFormatA8Unorm;
        case 87: return MTLPixelFormatBGRA8Unorm;
        case 91: return MTLPixelFormatBGRA8Unorm_sRGB;
        default: throw Rejected("unsupported DXGI color format " + std::to_string(dxgi));
    }
}

static MTLVertexFormat vertexFormat(unsigned dxgi) {
    switch (dxgi) {
        case 2: return MTLVertexFormatFloat4;
        case 6: return MTLVertexFormatFloat3;
        case 14: return MTLVertexFormatShort4;
        case 16: return MTLVertexFormatFloat2;
        case 28: return MTLVertexFormatUChar4Normalized;
        case 42: return MTLVertexFormatUInt;
        case 87: return MTLVertexFormatUChar4Normalized_BGRA;
        default: throw Rejected("unsupported DXGI vertex format " + std::to_string(dxgi));
    }
}

static MTLVertexDescriptor *vertexLayout(NSArray *attributes) {
    if (!attributes.count)
        return nil;
    auto *desc = [MTLVertexDescriptor vertexDescriptor];
    for (NSDictionary *a in attributes) {
        NSUInteger index = [a[@"buffer"] unsignedIntValue];
        auto *attr = desc.attributes[[a[@"location"] unsignedIntValue]];
        attr.bufferIndex = index;
        attr.offset = [a[@"offset"] unsignedIntValue];
        attr.format = vertexFormat([a[@"format"] unsignedIntValue]);
        auto *layout = desc.layouts[index];
        layout.stride = MTLBufferLayoutStrideDynamic;
        layout.stepFunction = [a[@"kind"] boolValue] ? MTLVertexStepFunctionPerInstance : MTLVertexStepFunctionPerVertex;
        layout.stepRate = 1;
    }
    return desc;
}

static NSArray *reflection(NSArray<id<MTLBinding>> *bindings) {
    require(bindings != nil, "missing Metal reflection");
    NSMutableArray *out = [NSMutableArray array];
    for (id<MTLBinding> b in bindings) {
        NSString *kind;
        switch (b.type) {
            case MTLBindingTypeBuffer: kind = @"buffer"; break;
            case MTLBindingTypeTexture: kind = @"texture"; break;
            case MTLBindingTypeSampler: kind = @"sampler"; break;
            case MTLBindingTypeThreadgroupMemory: continue;
            default: kind = @"other"; break;
        }
        NSUInteger count = b.type == MTLBindingTypeTexture ? [(id<MTLTextureBinding>)b arrayLength] : 1;
        [out addObject:@{@"namespace": kind, @"slot": @(b.index), @"count": @(MAX(count, 1u)),
                         @"access": @(b.access), @"used": @(b.used)}];
    }
    return out;
}

static MTLSize size3(NSArray<NSNumber *> *v) {
    require(v.count == 3, "expected xyz");
    return MTLSizeMake(v[0].unsignedIntegerValue, v[1].unsignedIntegerValue, v[2].unsignedIntegerValue);
}

static MTLRegion region(id<MTLTexture> t) {
    return MTLRegionMake2D(0, 0, t.width, t.height);
}

static NSUInteger rowBytes(id<MTLTexture> t) {
    switch (t.pixelFormat) {
        case MTLPixelFormatR8Unorm: return t.width;
        case MTLPixelFormatRG11B10Float: return 4 * t.width;
        case MTLPixelFormatRGBA32Float: return 16 * t.width;
        default: throw std::runtime_error("unsupported test texture");
    }
}

// Test data uses tightly packed shared buffers, the texture formats above and
// point samplers. Retain the objects as well as making all indirect resources resident.
struct Resources {
    id<MTLDevice> device;
    id<MTLResidencySet> resident;
    NSMutableDictionary *objects = [NSMutableDictionary dictionary];
    // Indirect tables may be referenced only by GPU address until submission completes.
    NSMutableArray<id<MTLBuffer>> *buffers = [NSMutableArray array];
    id<MTL4ArgumentTable> table;

    explicit Resources(id<MTLDevice> d) : device(d) {
        NSError *e = nil;
        resident = [d newResidencySetWithDescriptor:[MTLResidencySetDescriptor new] error:&e];
        require(resident != nil, "residency set", e);
        newTable();
    }

    void newTable() {
        NSError *e = nil;
        auto *desc = [MTL4ArgumentTableDescriptor new];
        desc.maxBufferBindCount = 31;
        desc.maxTextureBindCount = 128;
        desc.maxSamplerStateBindCount = 16;
        desc.supportAttributeStrides = YES;
        desc.initializeBindings = YES;
        table = [device newArgumentTableWithDescriptor:desc error:&e];
        require(table != nil, "argument table", e);
    }

    id<MTLBuffer> buffer(const void *bytes, NSUInteger length) {
        auto b = [device newBufferWithBytes:bytes length:length options:MTLResourceStorageModeShared];
        require(b != nil, "shared buffer");
        [buffers addObject:b];
        [resident addAllocation:b];
        return b;
    }

    void create(NSString *name, NSDictionary *spec) {
        NSString *kind = spec[@"kind"];
        if ([kind isEqual:@"sampler"]) {
            auto *desc = [MTLSamplerDescriptor new];
            desc.supportArgumentBuffers = YES;
            desc.sAddressMode = [spec[@"mirror"] boolValue] ? MTLSamplerAddressModeMirrorRepeat : MTLSamplerAddressModeClampToEdge;
            objects[name] = [device newSamplerStateWithDescriptor:desc];
            require(objects[name] != nil, "sampler");
            return;
        }
        NSData *data = [[NSData alloc] initWithBase64EncodedString:spec[@"data"] options:0];
        require(data.length > 0, "fixture data");
        if ([kind isEqual:@"buffer"]) {
            objects[name] = buffer(data.bytes, data.length);
            return;
        }
        require([kind isEqual:@"texture"], "unknown fixture resource");
        auto format = [spec[@"r8"] boolValue] ? MTLPixelFormatR8Unorm :
                      [spec[@"rgb11"] boolValue] ? MTLPixelFormatRG11B10Float : MTLPixelFormatRGBA32Float;
        auto *desc = [MTLTextureDescriptor texture2DDescriptorWithPixelFormat:format
            width:[spec[@"width"] unsignedIntegerValue] height:[spec[@"height"] unsignedIntegerValue] mipmapped:NO];
        desc.storageMode = MTLStorageModeShared;
        desc.usage = MTLTextureUsageShaderRead | MTLTextureUsageShaderWrite | MTLTextureUsageRenderTarget;
        auto t = [device newTextureWithDescriptor:desc];
        require(t != nil, "test texture");
        NSUInteger stride = rowBytes(t);
        require(data.length == stride * t.height, "texture size mismatch");
        [t replaceRegion:region(t) mipmapLevel:0 withBytes:data.bytes bytesPerRow:stride];
        [resident addAllocation:t];
        objects[name] = t;
    }

    // MSC automatic linear layout, matching runtime::DescriptorTableEntry.
    // For a tier 2 array only the resource ID or address is copied.
    struct Descriptor { uint64_t address, texture, metadata; };
    static_assert(sizeof(Descriptor) == 24);
    Descriptor descriptor(NSString *name) {
        id obj = objects[name];
        require(obj != nil, "missing fixture binding");
        if ([obj conformsToProtocol:@protocol(MTLBuffer)]) {
            id<MTLBuffer> b = obj;
            return {b.gpuAddress, 0, b.length};
        }
        if ([obj conformsToProtocol:@protocol(MTLTexture)])
            return {0, [obj gpuResourceID]._impl, 0};
        return {[obj gpuResourceID]._impl, 0, 0};
    }

    void bind(NSDictionary *job) {
        for (NSDictionary *stream in job[@"streams"]) {
            id<MTLBuffer> b = objects[stream[@"name"]];
            require(b != nil, "missing vertex stream");
            [table setAddress:b.gpuAddress attributeStride:[stream[@"stride"] unsignedIntValue]
                  atIndex:[stream[@"buffer"] unsignedIntValue]];
        }
        if (NSDictionary *root = job[@"rooted"]) {
            // Reviewed scalar texture kernels only. Allocate each used table
            // to its declared length and leave all unreferenced entries zero.
            NSMutableData *args = [NSMutableData dataWithLength:[root[@"bytes"] unsignedIntValue]];
            for (NSDictionary *t in root[@"tables"]) {
                std::vector<Descriptor> entries([t[@"count"] unsignedIntValue]);
                for (NSDictionary *item in t[@"items"])
                    entries.at([item[@"index"] unsignedIntValue]) = descriptor(item[@"name"]);
                auto b = buffer(entries.data(), entries.size() * sizeof(Descriptor));
                uint64_t address = b.gpuAddress;
                NSUInteger offset = [t[@"offset"] unsignedIntValue];
                require(offset + sizeof(address) <= args.length, "table outside explicit root");
                [args replaceBytesInRange:NSMakeRange(offset, sizeof(address)) withBytes:&address];
            }
            auto b = buffer(args.bytes, args.length);
            [table setAddress:b.gpuAddress atIndex:2];
            return;
        }
        if (NSArray *linear = job[@"linear"]) {
            std::vector<Descriptor> descriptors(linear.count);
            for (NSDictionary *row in linear) {
                NSUInteger offset = [row[@"offset"] unsignedIntegerValue];
                require(offset % 24 == 0 && offset / 24 < linear.count, "unexpected MSC descriptor offset");
                descriptors[offset / 24] = descriptor(row[@"name"]);
            }
            auto b = buffer(descriptors.data(), descriptors.size() * sizeof(Descriptor));
            [table setAddress:b.gpuAddress atIndex:2];
            return;
        }
        for (NSDictionary *row in job[@"bindings"]) {
            NSUInteger index = [row[@"slot"] unsignedIntegerValue];
            if (NSArray *names = row[@"array"]) {
                require(device.argumentBuffersSupport == MTLArgumentBuffersTier2, "tier 2 required");
                std::vector<uint64_t> ids;
                for (NSString *name in names) {
                    auto entry = descriptor(name);
                    ids.push_back(entry.texture ? entry.texture : entry.address);
                }
                auto b = buffer(ids.data(), ids.size() * sizeof(uint64_t));
                [table setAddress:b.gpuAddress atIndex:index];
            } else {
                id obj = objects[row[@"name"]];
                require(obj != nil, "missing slot resource");
                if ([obj conformsToProtocol:@protocol(MTLBuffer)])
                    [table setAddress:[obj gpuAddress] atIndex:index];
                else if ([obj conformsToProtocol:@protocol(MTLTexture)])
                    [table setTexture:[obj gpuResourceID] atIndex:index];
                else
                    [table setSamplerState:[obj gpuResourceID] atIndex:index];
            }
        }
    }

    NSData *read(NSString *name) {
        id obj = objects[name];
        if ([obj conformsToProtocol:@protocol(MTLBuffer)]) {
            id<MTLBuffer> b = obj;
            return [NSData dataWithBytes:b.contents length:b.length];
        }
        require([obj conformsToProtocol:@protocol(MTLTexture)], "unknown output");
        id<MTLTexture> t = obj;
        NSUInteger stride = rowBytes(t);
        NSMutableData *bytes = [NSMutableData dataWithLength:stride * t.height];
        [t getBytes:bytes.mutableBytes bytesPerRow:stride fromRegion:region(t) mipmapLevel:0];
        return bytes;
    }
};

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
    require(dispatch_semaphore_wait(done, dispatch_time(DISPATCH_TIME_NOW, 30 * NSEC_PER_SEC)) == 0, "GPU timeout");
    require(!failure, "Metal command failed", failure);
}

static NSDictionary *run(NSDictionary *job) {
    id<MTLDevice> device = MTLCreateSystemDefaultDevice();
    require(device && [device supportsFamily:MTLGPUFamilyMetal4], "Metal 4 device required");
    NSError *e = nil;
    auto compiler = [device newCompilerWithDescriptor:[MTL4CompilerDescriptor new] error:&e];
    require(compiler != nil, "Metal 4 compiler", e);
    MTL4PipelineOptions *options = [MTL4PipelineOptions new];
    options.shaderReflection = MTL4ShaderReflectionBindingInfo;
    id<MTLComputePipelineState> compute = nil;
    id<MTLRenderPipelineState> render = nil;
    NSMutableDictionary *report = [@{@"device": device.name, @"registry_id": @(device.registryID),
                                     @"tier2": @(device.argumentBuffersSupport == MTLArgumentBuffersTier2)} mutableCopy];
    if (job[@"device_only"])
        return report;
    if (NSArray *entries = job[@"entries"]) {
        NSMutableArray *found = [NSMutableArray array];
        for (NSDictionary *spec in entries)
            [found addObject:@([library(device, spec).functionNames containsObject:spec[@"entry"]])];
        report[@"found"] = found;
        return report;
    }
    if (job[@"compute"]) {
        auto *desc = [MTL4ComputePipelineDescriptor new];
        desc.options = options;
        desc.computeFunctionDescriptor = function(device, job[@"compute"]);
        compute = [compiler newComputePipelineStateWithDescriptor:desc compilerTaskOptions:nil error:&e];
        if (!compute)
            throw Rejected(e ? e.description.UTF8String : "compute PSO rejected");
        report[@"bindings"] = reflection(compute.reflection.bindings);
        report[@"width"] = @(compute.threadExecutionWidth);
        report[@"max_threads"] = @(compute.maxTotalThreadsPerThreadgroup);
    } else {
        auto *desc = [MTL4RenderPipelineDescriptor new];
        desc.options = options;
        desc.vertexFunctionDescriptor = function(device, job[@"vertex"]);
        desc.fragmentFunctionDescriptor = function(device, job[@"fragment"]);
        desc.vertexDescriptor = vertexLayout(job[@"attributes"]);
        unsigned topology = job[@"topology"] ? [job[@"topology"] unsignedIntValue] : 3;
        if (topology < 1 || topology > 3)
            throw Rejected("expected D3D point, line or triangle topology");
        desc.inputPrimitiveTopology = static_cast<MTLPrimitiveTopologyClass>(topology);
        NSArray<NSNumber *> *colors = job[@"colors"] ?: @[@2];
        require(colors.count <= 8, "too many color attachments");
        for (NSUInteger i = 0; i < colors.count; ++i)
            desc.colorAttachments[i].pixelFormat = colorFormat(colors[i].unsignedIntValue);
        if (NSNumber *mask = job[@"write_mask"]) {
            unsigned d = mask.unsignedIntValue;
            require(colors.count == 1 && d <= 15, "expected a single D3D color write mask");
            auto bits = (d & 1 ? MTLColorWriteMaskRed : 0) | (d & 2 ? MTLColorWriteMaskGreen : 0) |
                        (d & 4 ? MTLColorWriteMaskBlue : 0) | (d & 8 ? MTLColorWriteMaskAlpha : 0);
            desc.colorAttachments[0].writeMask = static_cast<MTLColorWriteMask>(bits);
        }
        render = [compiler newRenderPipelineStateWithDescriptor:desc compilerTaskOptions:nil error:&e];
        if (!render)
            throw Rejected(e ? e.description.UTF8String : "linked render PSO rejected");
        report[@"vertex_bindings"] = reflection(render.reflection.vertexBindings);
        report[@"fragment_bindings"] = reflection(render.reflection.fragmentBindings);
    }
    if (!job[@"output"])
        return report;

    Resources r(device);
    for (NSString *name in job[@"resources"])
        r.create(name, job[@"resources"][name]);
    id<MTL4ArgumentTable> __attribute__((objc_precise_lifetime)) vertexTable = nil;
    if (NSDictionary *vertex = job[@"vertex_table"]) {
        r.bind(vertex);
        vertexTable = r.table;
        r.newTable();
    }
    r.bind(job);
    [r.resident commit];
    auto queue = [device newMTL4CommandQueue];
    id<MTL4CommandAllocator> __attribute__((objc_precise_lifetime)) allocator = [device newCommandAllocator];
    auto cb = [device newCommandBuffer];
    require(queue && allocator && cb, "Metal 4 submission objects");
    [cb beginCommandBufferWithAllocator:allocator];
    [cb useResidencySet:r.resident];
    if (compute) {
        if (NSNumber *width = job[@"wave"])
            require(compute.threadExecutionWidth == width.unsignedIntegerValue, "required wave width differs");
        MTLSize group = size3(job[@"threads"]);
        require(group.width * group.height * group.depth <= compute.maxTotalThreadsPerThreadgroup,
                "threadgroup exceeds pipeline limit");
        auto enc = [cb computeCommandEncoder];
        require(enc != nil, "compute encoder");
        [enc setComputePipelineState:compute];
        [enc setArgumentTable:r.table];
        [enc dispatchThreadgroups:size3(job[@"groups"]) threadsPerThreadgroup:group];
        [enc endEncoding];
    } else {
        auto *pass = [MTL4RenderPassDescriptor new];
        pass.colorAttachments[0].texture = r.objects[[job[@"output"] firstObject]];
        pass.colorAttachments[0].loadAction = MTLLoadActionClear;
        pass.colorAttachments[0].clearColor = [job[@"white_clear"] boolValue] ?
            MTLClearColorMake(1, 1, 1, 1) : MTLClearColorMake(0, 0, 0, 0);
        pass.colorAttachments[0].storeAction = MTLStoreActionStore;
        auto enc = [cb renderCommandEncoderWithDescriptor:pass];
        require(enc != nil, "render encoder");
        [enc setRenderPipelineState:render];
        if (vertexTable)
            [enc setArgumentTable:vertexTable atStages:MTLRenderStageVertex];
        [enc setArgumentTable:r.table atStages:MTLRenderStageFragment];
        if (NSNumber *count = job[@"strip_vertices"])
            [enc drawPrimitives:MTLPrimitiveTypeTriangleStrip vertexStart:0 vertexCount:count.unsignedIntegerValue];
        else
            [enc drawPrimitives:MTLPrimitiveTypeTriangle vertexStart:5 vertexCount:3 instanceCount:1 baseInstance:9];
        [enc endEncoding];
    }
    submit(queue, cb);
    NSMutableData *data = [NSMutableData data];
    for (NSString *name in job[@"output"])
        [data appendData:r.read(name)];
    report[@"data"] = [data base64EncodedStringWithOptions:0];
    return report;
}

int main() {
    @autoreleasepool {
        try {
            NSData *input = [NSFileHandle.fileHandleWithStandardInput readDataToEndOfFile];
            NSDictionary *job = [NSJSONSerialization JSONObjectWithData:input options:0 error:nil];
            require(job != nil, "invalid test job");
            NSData *result = [NSJSONSerialization dataWithJSONObject:run(job) options:0 error:nil];
            require(result && fwrite(result.bytes, 1, result.length, stdout) == result.length, "write result");
            return 0;
        } catch (const Rejected &e) {
            fprintf(stderr, "%s\n", e.what());
            return 2;
        } catch (const std::exception &e) {
            fprintf(stderr, "%s\n", e.what());
            return 1;
        }
    }
}
