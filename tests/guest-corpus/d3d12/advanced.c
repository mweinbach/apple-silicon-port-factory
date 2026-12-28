// Windows x64 guest for d3d12_advanced_e2e.rs. All checks run after a D3D12
// fence in the translated guest. shaders.h contains the repository fixtures.
#define WIDL_C_INLINE_WRAPPERS
#define COBJMACROS
#define INITGUID
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#include <d3d12.h>
#include <stdint.h>
#include <limits.h>
#include <string.h>
#include "shaders.h"

#define COUNT(a) (sizeof(a) / sizeof((a)[0]))
#define CODE(a)                                                                                              \
    (D3D12_SHADER_BYTECODE) { a, sizeof(a) }
#define CHECK(x)                                                                                             \
    do {                                                                                                     \
        if (!(x)) fail(__LINE__, #x, E_FAIL);                                                                \
    } while (0)
#define OK(x)                                                                                                \
    do {                                                                                                     \
        HRESULT hr_ = (x);                                                                                   \
        if (FAILED(hr_)) fail(__LINE__, #x, hr_);                                                            \
    } while (0)

static void say(const char *s) {
    DWORD written;
    DWORD length = 0;
    while (s[length]) length++;
    if (!WriteFile(GetStdHandle(STD_OUTPUT_HANDLE), s, length, &written, NULL) || written != length)
        ExitProcess(3);
}

static void hex(UINT value) {
    char text[11] = "0x00000000";
    for (UINT i = 0; i < 8; i++) text[9 - i] = "0123456789abcdef"[(value >> (4 * i)) & 15];
    say(text);
}

static void fail(int line, const char *what, HRESULT hr) {
    say("FAIL at line ");
    hex(line);
    say(" ");
    say(what);
    say(" hr=");
    hex(hr);
    say("\n");
    ExitProcess(1);
}

static ID3D12Device5 *dev;
static ID3D12CommandQueue *queue;
static ID3D12CommandAllocator *alloc;
static ID3D12GraphicsCommandList6 *list;
static ID3D12Fence *fence;
static UINT64 sequence;

// The fixture owns each COM reference until all submissions have completed.
// This also keeps objects referenced only by GPU addresses alive.
static IUnknown *owned[128];
static UINT num_owned;

static void own(void *p) {
    CHECK(p && num_owned < COUNT(owned));
    owned[num_owned++] = p;
}

static void finish(void) {
    ID3D12GraphicsCommandList6_Release(list);
    ID3D12CommandAllocator_Release(alloc);
    ID3D12CommandQueue_Release(queue);
    ID3D12Fence_Release(fence);
    while (num_owned) {
        IUnknown *p = owned[--num_owned];
        IUnknown_Release(p);
    }
    ID3D12Device5_Release(dev);
}

static void start(void) {
    OK(D3D12CreateDevice(NULL, D3D_FEATURE_LEVEL_12_0, &IID_ID3D12Device5, (void **)&dev));
    D3D12_COMMAND_QUEUE_DESC q = {.Type = D3D12_COMMAND_LIST_TYPE_DIRECT};
    OK(ID3D12Device5_CreateCommandQueue(dev, &q, &IID_ID3D12CommandQueue, (void **)&queue));
    OK(ID3D12Device5_CreateCommandAllocator(dev, q.Type, &IID_ID3D12CommandAllocator, (void **)&alloc));
    OK(ID3D12Device5_CreateCommandList(dev, 0, q.Type, alloc, NULL, &IID_ID3D12GraphicsCommandList6,
                                       (void **)&list));
    OK(ID3D12Device5_CreateFence(dev, 0, D3D12_FENCE_FLAG_NONE, &IID_ID3D12Fence, (void **)&fence));
}

static void submit(void) {
    ID3D12CommandList *base = (ID3D12CommandList *)list;
    OK(ID3D12GraphicsCommandList6_Close(list));
    ID3D12CommandQueue_ExecuteCommandLists(queue, 1, &base);
    OK(ID3D12CommandQueue_Signal(queue, fence, ++sequence));
    HANDLE event = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(event);
    OK(ID3D12Fence_SetEventOnCompletion(fence, sequence, event));
    CHECK(WaitForSingleObject(event, 30000) == WAIT_OBJECT_0);
    CloseHandle(event);
    OK(ID3D12Device5_GetDeviceRemovedReason(dev));
    CHECK(ID3D12Fence_GetCompletedValue(fence) == sequence);
    OK(ID3D12CommandAllocator_Reset(alloc));
    OK(ID3D12GraphicsCommandList6_Reset(list, alloc, NULL));
}

static ID3D12Resource *resource(D3D12_HEAP_TYPE heap, D3D12_RESOURCE_DESC d, D3D12_RESOURCE_STATES state) {
    D3D12_HEAP_PROPERTIES hp = {.Type = heap};
    ID3D12Resource *r;
    OK(ID3D12Device5_CreateCommittedResource(dev, &hp, D3D12_HEAP_FLAG_NONE, &d, state, NULL,
                                             &IID_ID3D12Resource, (void **)&r));
    own(r);
    return r;
}

static ID3D12Resource *buffer(D3D12_HEAP_TYPE heap, UINT64 size, D3D12_RESOURCE_STATES state) {
    D3D12_RESOURCE_DESC d = {
        .Dimension = D3D12_RESOURCE_DIMENSION_BUFFER,
        .Width = size,
        .Height = 1,
        .DepthOrArraySize = 1,
        .MipLevels = 1,
        .SampleDesc.Count = 1,
        .Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
    };
    if (heap == D3D12_HEAP_TYPE_DEFAULT) d.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    return resource(heap, d, state);
}

static UINT64 va(ID3D12Resource *r) { return ID3D12Resource_GetGPUVirtualAddress(r); }

static void *map(ID3D12Resource *r) {
    void *p;
    OK(ID3D12Resource_Map(r, 0, NULL, &p));
    CHECK(p != NULL);
    return p;
}

static ID3D12Resource *upload(const void *data, size_t size) {
    ID3D12Resource *r = buffer(D3D12_HEAP_TYPE_UPLOAD, size, D3D12_RESOURCE_STATE_GENERIC_READ);
    memcpy(map(r), data, size);
    ID3D12Resource_Unmap(r, 0, NULL);
    return r;
}

static ID3D12Resource *readback(UINT64 size) {
    return buffer(D3D12_HEAP_TYPE_READBACK, size, D3D12_RESOURCE_STATE_COPY_DEST);
}

static void transition(ID3D12Resource *r, D3D12_RESOURCE_STATES before, D3D12_RESOURCE_STATES after) {
    D3D12_RESOURCE_BARRIER b = {
        .Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        .Transition = {r, D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES, before, after},
    };
    ID3D12GraphicsCommandList6_ResourceBarrier(list, 1, &b);
}

// Pre-fill every output word, including zero-valued fields. A skipped store
// cannot pass merely because a new allocation happened to be zero.
static ID3D12Resource *poisoned_uav(UINT size) {
    ID3D12Resource *src = buffer(D3D12_HEAP_TYPE_UPLOAD, size, D3D12_RESOURCE_STATE_GENERIC_READ);
    memset(map(src), 0xcc, size);
    ID3D12Resource_Unmap(src, 0, NULL);
    ID3D12Resource *out = buffer(D3D12_HEAP_TYPE_DEFAULT, size, D3D12_RESOURCE_STATE_COPY_DEST);
    ID3D12GraphicsCommandList6_CopyResource(list, out, src);
    transition(out, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
    return out;
}

static ID3D12RootSignature *root(D3D12_ROOT_PARAMETER *params, UINT n, D3D12_ROOT_SIGNATURE_FLAGS flags) {
    D3D12_ROOT_SIGNATURE_DESC d = {.NumParameters = n, .pParameters = params, .Flags = flags};
    ID3DBlob *blob = NULL;
    OK(D3D12SerializeRootSignature(&d, D3D_ROOT_SIGNATURE_VERSION_1, &blob, NULL));
    ID3D12RootSignature *r;
    OK(ID3D12Device5_CreateRootSignature(dev, 0, ID3D10Blob_GetBufferPointer(blob),
                                         ID3D10Blob_GetBufferSize(blob), &IID_ID3D12RootSignature,
                                         (void **)&r));
    ID3D10Blob_Release(blob);
    own(r);
    return r;
}

static void word(const char *stage, UINT row, UINT col, uint32_t got, uint32_t expected) {
    if (got != expected) {
        say("FAIL ");
        say(stage);
        say(" row=");
        hex(row);
        say(" col=");
        hex(col);
        say(" got=");
        hex(got);
        say(" expected=");
        hex(expected);
        say("\n");
        ExitProcess(2);
    }
}

// Two BLASes, then a TLAS. The AS storage and the scratch storage are sized
// by the guest API. Keep the resources alive through execution.
static UINT64 build(D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS inputs) {
    D3D12_RAYTRACING_ACCELERATION_STRUCTURE_PREBUILD_INFO info = {0};
    ID3D12Device5_GetRaytracingAccelerationStructurePrebuildInfo(dev, &inputs, &info);
    CHECK(info.ResultDataMaxSizeInBytes && info.ScratchDataSizeInBytes);
    ID3D12Resource *result = buffer(D3D12_HEAP_TYPE_DEFAULT, info.ResultDataMaxSizeInBytes,
                                    D3D12_RESOURCE_STATE_RAYTRACING_ACCELERATION_STRUCTURE);
    ID3D12Resource *scratch =
        buffer(D3D12_HEAP_TYPE_DEFAULT, info.ScratchDataSizeInBytes, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
    D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC build_desc = {
        .DestAccelerationStructureData = va(result),
        .Inputs = inputs,
        .ScratchAccelerationStructureData = va(scratch),
    };
    ID3D12GraphicsCommandList6_BuildRaytracingAccelerationStructure(list, &build_desc, 0, NULL);
    D3D12_RESOURCE_BARRIER b = {.Type = D3D12_RESOURCE_BARRIER_TYPE_UAV, .UAV.pResource = result};
    ID3D12GraphicsCommandList6_ResourceBarrier(list, 1, &b);
    return va(result);
}

static UINT64 scene(void) {
    float vertices[][3] = {{0, 0, 0}, {1, 0, 0}, {0, 1, 0}};
    D3D12_RAYTRACING_AABB box = {0, 0, -0.125f, 1, 1, 0.375f};
    D3D12_RAYTRACING_GEOMETRY_DESC geometry[] = {
        {.Type = D3D12_RAYTRACING_GEOMETRY_TYPE_TRIANGLES,
         .Triangles = {.VertexFormat = DXGI_FORMAT_R32G32B32_FLOAT,
                       .VertexCount = 3,
                       .VertexBuffer = {va(upload(vertices, sizeof(vertices))), sizeof(vertices[0])}}},
        {.Type = D3D12_RAYTRACING_GEOMETRY_TYPE_PROCEDURAL_PRIMITIVE_AABBS,
         .Flags = D3D12_RAYTRACING_GEOMETRY_FLAG_NO_DUPLICATE_ANYHIT_INVOCATION,
         .AABBs = {.AABBCount = 1, .AABBs = {va(upload(&box, sizeof(box))), sizeof(box)}}},
    };
    D3D12_RAYTRACING_INSTANCE_DESC instances[2] = {0};
    for (UINT i = 0; i < 2; i++) {
        D3D12_RAYTRACING_INSTANCE_DESC *p = &instances[i];
        for (UINT axis = 0; axis < 3; axis++) p->Transform[axis][axis] = 1;
        p->Transform[0][3] = (float)i;
        p->Transform[2][3] = (float)(i + 1);
        p->InstanceID = 7 + i;
        p->InstanceMask = 1 << i;
        p->InstanceContributionToHitGroupIndex = i;
        p->AccelerationStructure = build((D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS){
            .Type = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL,
            .NumDescs = 1,
            .pGeometryDescs = &geometry[i],
        });
    }
    return build((D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_INPUTS){
        .Type = D3D12_RAYTRACING_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL,
        .NumDescs = COUNT(instances),
        .InstanceDescs = va(upload(instances, sizeof(instances))),
    });
}

static ID3D12StateObject *ray_state(ID3D12RootSignature *global) {
    D3D12_ROOT_PARAMETER tags[] = {
        {.ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS, .Constants = {1, 2, 1}},
        {.ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS, .Constants = {3, 2, 1}},
    };
    ID3D12RootSignature *local = root(tags, COUNT(tags), D3D12_ROOT_SIGNATURE_FLAG_LOCAL_ROOT_SIGNATURE);
    D3D12_EXPORT_DESC exports[] = {
        {.Name = L"Launch"}, {.Name = L"Sky"},        {.Name = L"Triangle"}, {.Name = L"Bounds"},
        {.Name = L"Filter"}, {.Name = L"Procedural"}, {.Name = L"Add"},
    };
    D3D12_DXIL_LIBRARY_DESC lib = {CODE(native_ray), COUNT(exports), exports};
    D3D12_HIT_GROUP_DESC tri = {
        .HitGroupExport = L"Tri",
        .Type = D3D12_HIT_GROUP_TYPE_TRIANGLES,
        .ClosestHitShaderImport = L"Triangle",
    };
    D3D12_HIT_GROUP_DESC box = {
        .HitGroupExport = L"Box",
        .Type = D3D12_HIT_GROUP_TYPE_PROCEDURAL_PRIMITIVE,
        .AnyHitShaderImport = L"Filter",
        .ClosestHitShaderImport = L"Procedural",
        .IntersectionShaderImport = L"Bounds",
    };
    D3D12_RAYTRACING_SHADER_CONFIG shader = {16, 8};
    D3D12_RAYTRACING_PIPELINE_CONFIG pipeline = {2};
    D3D12_STATE_SUBOBJECT parts[] = {
        {D3D12_STATE_SUBOBJECT_TYPE_GLOBAL_ROOT_SIGNATURE, &global},
        {D3D12_STATE_SUBOBJECT_TYPE_LOCAL_ROOT_SIGNATURE, &local},
        {D3D12_STATE_SUBOBJECT_TYPE_DXIL_LIBRARY, &lib},
        {D3D12_STATE_SUBOBJECT_TYPE_HIT_GROUP, &tri},
        {D3D12_STATE_SUBOBJECT_TYPE_HIT_GROUP, &box},
        {D3D12_STATE_SUBOBJECT_TYPE_RAYTRACING_SHADER_CONFIG, &shader},
        {D3D12_STATE_SUBOBJECT_TYPE_RAYTRACING_PIPELINE_CONFIG, &pipeline},
    };
    D3D12_STATE_OBJECT_DESC d = {D3D12_STATE_OBJECT_TYPE_RAYTRACING_PIPELINE, COUNT(parts), parts};
    ID3D12StateObject *state;
    OK(ID3D12Device5_CreateStateObject(dev, &d, &IID_ID3D12StateObject, (void **)&state));
    own(state);
    return state;
}

static uint32_t bits(float f) {
    uint32_t u;
    memcpy(&u, &f, sizeof(u));
    return u;
}

enum { WIDTH = 3, HEIGHT = 2, DEPTH = 2, LANES = WIDTH * HEIGHT * DEPTH, PASSES = 2 };

// Analytic reference for native_ray.hlsl. Origins are (x+.25, .25, -1).
// At x=0 a ray hits the triangle at z=1. Its optional bounce misses. At x=1
// it enters the translated box. Both reports invoke Filter. Rejecting the
// far report changes the winning attribute even though the same near t wins.
// At x=2 it misses both. Add consumes two separate local constants.
static void check_rays(const uint32_t *p) {
    const UINT guard = 0xcccccccc;
    for (UINT j = 0; j < 4; j++) {
        word("leading guard", 0, j, p[j], guard);
        word("trailing guard", 0, j, p[4 * (1 + PASSES * LANES) + j], guard);
    }
    for (UINT pass = 0; pass < PASSES; pass++) {
        for (UINT i = 0; i < LANES; i++) {
            UINT tag, count, aux;
            float distance;
            switch (i % WIDTH) {
            case 0:
                tag = 23 + (pass ? 17 : 0);
                count = pass ? 101 : 1;
                distance = pass ? 8 : 2;
                aux = 255 + (pass ? bits(1.5f) : 0);
                break;
            case 1:
                tag = 31 + (pass ? 4 : 2);
                count = 22;
                distance = 3;
                // Instance id 8, instance index 1, translation (1,0,2),
                // winning hit kind 6 and attribute value 7.
                aux = (8 << 12) | (1 << 20) | (3 << 28) | (6 << 8) | 7;
                break;
            default:
                tag = 17;
                count = 100;
                distance = 10;
                aux = bits(-1);
            }
            UINT z = i / (WIDTH * HEIGHT);
            UINT expected[] = {11 + i + tag + 41 + 13, count, bits(distance), aux ^ i ^ (z << 16)};
            for (UINT j = 0; j < 4; j++)
                word("DispatchRays", pass * LANES + i, j, p[4 * (1 + pass * LANES + i) + j], expected[j]);
        }
    }
}

// A GPU-rejected record must remove the guest device before the queue
// fence can report normal completion. Never examine partial output.
static void expect_identifier_fault(void) {
    HANDLE event = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK(event);
    OK(ID3D12Fence_SetEventOnCompletion(fence, 1, event));
    ID3D12CommandList *base = (ID3D12CommandList *)list;
    OK(ID3D12GraphicsCommandList6_Close(list));
    ID3D12CommandQueue_ExecuteCommandLists(queue, 1, &base);
    HRESULT signal = ID3D12CommandQueue_Signal(queue, fence, 1);
    CHECK(signal == S_OK || signal == DXGI_ERROR_DEVICE_REMOVED);
    CHECK(WaitForSingleObject(event, 30000) == WAIT_OBJECT_0);
    CloseHandle(event);
    CHECK(ID3D12Fence_GetCompletedValue(fence) == UINT64_MAX);
    CHECK(ID3D12Device5_GetDeviceRemovedReason(dev) == DXGI_ERROR_DRIVER_INTERNAL_ERROR);
    CHECK(ID3D12CommandQueue_Signal(queue, fence, 2) == DXGI_ERROR_DEVICE_REMOVED);
    say("ADVANCED rejected damaged shader identifier and retired fence\n");
}

static void rays(UINT64 tlas, int corrupt) {
    D3D12_ROOT_PARAMETER params[] = {
        {.ParameterType = D3D12_ROOT_PARAMETER_TYPE_SRV, .Descriptor = {2, 1}},
        {.ParameterType = D3D12_ROOT_PARAMETER_TYPE_UAV, .Descriptor = {3, 0}},
        {.ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS, .Constants = {0, 0, 8}},
    };
    ID3D12RootSignature *global = root(params, COUNT(params), D3D12_ROOT_SIGNATURE_FLAG_NONE);
    ID3D12StateObject *state = ray_state(global);
    ID3D12StateObjectProperties *props;
    OK(ID3D12StateObject_QueryInterface(state, &IID_ID3D12StateObjectProperties, (void **)&props));
    own(props);
    const WCHAR *names[] = {L"Launch", L"Sky", L"Tri", L"Box", L"Add"};
    const UINT tags[] = {11, 17, 23, 31, 41};
    UINT table[5][16] = {0};
    for (UINT i = 0; i < COUNT(names); i++) {
        const void *id = ID3D12StateObjectProperties_GetShaderIdentifier(props, names[i]);
        CHECK(id != NULL);
        memcpy(table[i], id, D3D12_SHADER_IDENTIFIER_SIZE_IN_BYTES);
        table[i][8] = tags[i];
        table[i][9] = 13;
    }
    if (corrupt) table[1][6] ^= 1;
    UINT64 sbt = va(upload(table, sizeof(table)));
    D3D12_DISPATCH_RAYS_DESC d = {
        .RayGenerationShaderRecord = {sbt, 64},
        .MissShaderTable = {sbt + 64, 64, 64},
        .HitGroupTable = {sbt + 128, 128, 64},
        .CallableShaderTable = {sbt + 256, 64, 64},
        .Width = WIDTH,
        .Height = HEIGHT,
        .Depth = DEPTH,
    };
    UINT bytes = 4 * sizeof(UINT) * (2 + PASSES * LANES);
    ID3D12Resource *out = poisoned_uav(bytes);
    ID3D12Resource *rb = readback(bytes);
    ID3D12GraphicsCommandList6_SetPipelineState1(list, state);
    ID3D12GraphicsCommandList6_SetComputeRootSignature(list, global);
    ID3D12GraphicsCommandList6_SetComputeRootShaderResourceView(list, 0, tlas);
    for (UINT pass = 0; pass < PASSES; pass++) {
        UINT constants[] = {0, 3, pass, 0, 1, 0, 0, pass};
        ID3D12GraphicsCommandList6_SetComputeRootUnorderedAccessView(list, 1,
                                                                     va(out) + 16 * (1 + pass * LANES));
        ID3D12GraphicsCommandList6_SetComputeRoot32BitConstants(list, 2, COUNT(constants), constants, 0);
        ID3D12GraphicsCommandList6_DispatchRays(list, &d);
        if (corrupt) {
            expect_identifier_fault();
            return;
        }
    }
    transition(out, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE);
    ID3D12GraphicsCommandList6_CopyResource(list, rb, out);
    submit();
    check_rays(map(rb));
    ID3D12Resource_Unmap(rb, 0, NULL);
    say("ADVANCED DXR matched 24 ray payloads and both guards\n");
}

// rayquery.hlsl casts eight +Z rays. The non-opaque triangle at z=1
// commits exactly for interior barycentrics. The box is ignored. Both the
// heap descriptor and the root SRV must produce identical words.
static void inline_queries(UINT64 tlas) {
    D3D12_DESCRIPTOR_RANGE range = {.RangeType = D3D12_DESCRIPTOR_RANGE_TYPE_SRV, .NumDescriptors = 1};
    D3D12_ROOT_PARAMETER params[] = {
        {.ParameterType = D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE, .DescriptorTable = {1, &range}},
        {.ParameterType = D3D12_ROOT_PARAMETER_TYPE_SRV, .Descriptor = {1, 0}},
        {.ParameterType = D3D12_ROOT_PARAMETER_TYPE_UAV, .Descriptor = {0, 0}},
        {.ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS, .Constants = {0, 0, 4}},
        {.ParameterType = D3D12_ROOT_PARAMETER_TYPE_SRV, .Descriptor = {2, 0}},
    };
    ID3D12RootSignature *rs = root(params, COUNT(params), D3D12_ROOT_SIGNATURE_FLAG_NONE);
    D3D12_COMPUTE_PIPELINE_STATE_DESC d = {.pRootSignature = rs, .CS = CODE(ray_query)};
    ID3D12PipelineState *pso;
    OK(ID3D12Device5_CreateComputePipelineState(dev, &d, &IID_ID3D12PipelineState, (void **)&pso));
    own(pso);
    D3D12_DESCRIPTOR_HEAP_DESC hd = {
        .Type = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV,
        .NumDescriptors = 1,
        .Flags = D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
    };
    ID3D12DescriptorHeap *heap;
    OK(ID3D12Device5_CreateDescriptorHeap(dev, &hd, &IID_ID3D12DescriptorHeap, (void **)&heap));
    own(heap);
    D3D12_SHADER_RESOURCE_VIEW_DESC view = {
        .ViewDimension = D3D12_SRV_DIMENSION_RAYTRACING_ACCELERATION_STRUCTURE,
        .Shader4ComponentMapping = D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        .RaytracingAccelerationStructure.Location = tlas,
    };
    ID3D12Device5_CreateShaderResourceView(dev, NULL, &view,
                                           ID3D12DescriptorHeap_GetCPUDescriptorHandleForHeapStart(heap));
    float xy[][2] = {{.25f, .25f},  {.5f, .125f}, {1.25f, .25f}, {2, .5f},
                     {.125f, .75f}, {-.5f, .25f}, {.75f, .75f},  {.5f, .25f}};
    enum { BYTES = 2 * 8 * 8 * sizeof(UINT) };
    ID3D12Resource *out = poisoned_uav(BYTES);
    ID3D12Resource *rb = readback(BYTES);
    ID3D12GraphicsCommandList6_SetPipelineState(list, pso);
    ID3D12GraphicsCommandList6_SetComputeRootSignature(list, rs);
    ID3D12GraphicsCommandList6_SetDescriptorHeaps(list, 1, &heap);
    ID3D12GraphicsCommandList6_SetComputeRootDescriptorTable(
        list, 0, ID3D12DescriptorHeap_GetGPUDescriptorHandleForHeapStart(heap));
    ID3D12GraphicsCommandList6_SetComputeRootShaderResourceView(list, 1, tlas);
    ID3D12GraphicsCommandList6_SetComputeRootShaderResourceView(list, 4, va(upload(xy, sizeof(xy))));
    for (UINT i = 0; i < 2; i++) {
        UINT constants[] = {i, 0, 3, 0};
        ID3D12GraphicsCommandList6_SetComputeRoot32BitConstants(list, 3, COUNT(constants), constants, 0);
        ID3D12GraphicsCommandList6_SetComputeRootUnorderedAccessView(list, 2, va(out) + i * BYTES / 2);
        ID3D12GraphicsCommandList6_Dispatch(list, 1, 1, 1);
    }
    transition(out, D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE);
    ID3D12GraphicsCommandList6_CopyResource(list, rb, out);
    submit();
    const UINT *p = map(rb);
    for (UINT i = 0; i < 2 * COUNT(xy); i++) {
        float x = xy[i % COUNT(xy)][0], y = xy[i % COUNT(xy)][1];
        UINT hit[] = {1, 7, 0, 0, bits(2), bits(x), bits(y), 0};
        UINT miss[] = {0, UINT_MAX, UINT_MAX, UINT_MAX, 0, 0, 0, 0};
        const UINT *expected = x > 0 && y > 0 && x + y < 1 ? hit : miss;
        for (UINT j = 0; j < 8; j++) word("RayQuery", i, j, p[8 * i + j], expected[j]);
    }
    ID3D12Resource_Unmap(rb, 0, NULL);
    say("ADVANCED RayQuery matched 16 rays through table and root SRVs\n");
}

enum { N = 32 };

static D3D12_BLEND_DESC blend(void) {
    D3D12_BLEND_DESC b = {0};
    b.RenderTarget[0] = (D3D12_RENDER_TARGET_BLEND_DESC){
        .SrcBlend = D3D12_BLEND_ONE,
        .DestBlend = D3D12_BLEND_ZERO,
        .BlendOp = D3D12_BLEND_OP_ADD,
        .SrcBlendAlpha = D3D12_BLEND_ONE,
        .DestBlendAlpha = D3D12_BLEND_ZERO,
        .BlendOpAlpha = D3D12_BLEND_OP_ADD,
        .LogicOp = D3D12_LOGIC_OP_NOOP,
        .RenderTargetWriteMask = D3D12_COLOR_WRITE_ENABLE_ALL,
    };
    return b;
}

static D3D12_RASTERIZER_DESC raster(void) {
    return (D3D12_RASTERIZER_DESC){
        .FillMode = D3D12_FILL_MODE_SOLID,
        .CullMode = D3D12_CULL_MODE_NONE,
        .DepthClipEnable = TRUE,
    };
}

static ID3D12Resource *begin_image(ID3D12RootSignature *rs, ID3D12PipelineState *pso) {
    D3D12_RESOURCE_DESC desc = {
        .Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        .Width = N,
        .Height = N,
        .DepthOrArraySize = 1,
        .MipLevels = 1,
        .Format = DXGI_FORMAT_R8G8B8A8_UNORM,
        .SampleDesc.Count = 1,
        .Flags = D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET,
    };
    ID3D12Resource *rt = resource(D3D12_HEAP_TYPE_DEFAULT, desc, D3D12_RESOURCE_STATE_RENDER_TARGET);
    ID3D12DescriptorHeap *heap;
    D3D12_DESCRIPTOR_HEAP_DESC hd = {.Type = D3D12_DESCRIPTOR_HEAP_TYPE_RTV, .NumDescriptors = 1};
    OK(ID3D12Device5_CreateDescriptorHeap(dev, &hd, &IID_ID3D12DescriptorHeap, (void **)&heap));
    own(heap);
    D3D12_CPU_DESCRIPTOR_HANDLE rtv = ID3D12DescriptorHeap_GetCPUDescriptorHandleForHeapStart(heap);
    ID3D12Device5_CreateRenderTargetView(dev, rt, NULL, rtv);
    D3D12_VIEWPORT vp = {0, 0, N, N, 0, 1};
    D3D12_RECT rect = {0, 0, N, N};
    const float clear[4] = {0};
    ID3D12GraphicsCommandList6_ClearRenderTargetView(list, rtv, clear, 0, NULL);
    ID3D12GraphicsCommandList6_OMSetRenderTargets(list, 1, &rtv, FALSE, NULL);
    ID3D12GraphicsCommandList6_RSSetViewports(list, 1, &vp);
    ID3D12GraphicsCommandList6_RSSetScissorRects(list, 1, &rect);
    ID3D12GraphicsCommandList6_SetGraphicsRootSignature(list, rs);
    ID3D12GraphicsCommandList6_SetPipelineState(list, pso);
    return rt;
}

static uint32_t rgba(UINT r, UINT g, UINT b, UINT a) { return r | (g << 8) | (b << 16) | (a << 24); }

static void check_image(const char *stage, ID3D12Resource *rt, uint32_t (*pixel)(UINT, UINT, UINT),
                        UINT variant) {
    D3D12_RESOURCE_DESC d = ID3D12Resource_GetDesc(rt);
    D3D12_PLACED_SUBRESOURCE_FOOTPRINT fp;
    UINT64 size;
    ID3D12Device5_GetCopyableFootprints(dev, &d, 0, 1, 0, &fp, NULL, NULL, &size);
    CHECK(fp.Footprint.RowPitch >= N * 4 && size >= fp.Offset + (N - 1) * fp.Footprint.RowPitch + N * 4);
    ID3D12Resource *rb = readback(size);
    D3D12_TEXTURE_COPY_LOCATION dst = {
        .pResource = rb, .Type = D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT, .PlacedFootprint = fp};
    D3D12_TEXTURE_COPY_LOCATION src = {.pResource = rt, .Type = D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX};
    transition(rt, D3D12_RESOURCE_STATE_RENDER_TARGET, D3D12_RESOURCE_STATE_COPY_SOURCE);
    ID3D12GraphicsCommandList6_CopyTextureRegion(list, &dst, 0, 0, 0, &src, NULL);
    submit();
    const unsigned char *data = map(rb);
    for (UINT y = 0; y < N; y++) {
        const unsigned char *row = data + fp.Offset + y * fp.Footprint.RowPitch;
        for (UINT x = 0; x < N; x++) {
            uint32_t got;
            memcpy(&got, row + 4 * x, sizeof(got));
            word(stage, y, x, got, pixel(x, y, variant));
        }
    }
    ID3D12Resource_Unmap(rb, 0, NULL);
    say("ADVANCED ");
    say(stage);
    say(" matched all 1024 RGBA8 pixels\n");
}

// mesh.hlsl covers four quadrants. With an amplification stage the payload
// compacts surviving quadrants after removing the top right one.
static uint32_t mesh_pixel(UINT x, UINT y, UINT mask) {
    UINT quadrant = (x >= N / 2) + 2 * (y >= N / 2);
    if (mask & (1u << quadrant)) return 0;
    switch (quadrant) {
    case 0:
        return rgba(255, 0, 0, 255);
    case 1:
        return rgba(0, 255, 0, 255);
    case 2:
        return rgba(0, 0, 255, 255);
    default:
        return rgba(89, 89, 89, 255);
    }
}

// Outside the scissor we see only the counted indirect command. Inside,
// ExecuteIndirect has reset both named constants. All four quadrants
// must survive and the fourth is opaque black (distinct from clear).
static uint32_t indirect_pixel(UINT x, UINT y, UINT mask) {
    if (x < 8 || x >= 24 || y < 8 || y >= 24) return mesh_pixel(x, y, mask);
    if (x >= N / 2 && y >= N / 2) return rgba(0, 0, 0, 255);
    return mesh_pixel(x, y, 0);
}

// Align each stream element to a pointer, while keeping the natural alignment
// of its inner field. In particular, blend data begins four bytes after type.
#define PART(T)                                                                                              \
    struct __attribute__((aligned(8))) {                                                                     \
        D3D12_PIPELINE_STATE_SUBOBJECT_TYPE type;                                                            \
        T value;                                                                                             \
    }

static void mesh(UINT amplified) {
    D3D12_ROOT_PARAMETER param = {.ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
                                  .Constants = {0, 0, 4}};
    ID3D12RootSignature *rs = root(&param, 1, D3D12_ROOT_SIGNATURE_FLAG_NONE);
    struct {
        PART(ID3D12RootSignature *) root;
        PART(D3D12_SHADER_BYTECODE) ms;
        PART(D3D12_SHADER_BYTECODE) ps;
        PART(D3D12_BLEND_DESC) blend;
        PART(D3D12_RASTERIZER_DESC) raster;
        PART(D3D12_DEPTH_STENCIL_DESC) depth;
        PART(D3D12_PRIMITIVE_TOPOLOGY_TYPE) topology;
        PART(struct D3D12_RT_FORMAT_ARRAY) formats;
        PART(D3D12_SHADER_BYTECODE) as;
    } stream = {
        .root = {D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_ROOT_SIGNATURE, rs},
        .ms = {D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_MS, amplified ? CODE(mesh_ms) : CODE(mesh_direct)},
        .ps = {D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PS, CODE(mesh_ps)},
        .blend = {D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_BLEND, blend()},
        .raster = {D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RASTERIZER, raster()},
        .depth = {D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_DEPTH_STENCIL, {0}},
        .topology = {D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_PRIMITIVE_TOPOLOGY,
                     D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE},
        .formats = {D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_RENDER_TARGET_FORMATS,
                    {{DXGI_FORMAT_R8G8B8A8_UNORM}, 1}},
        .as = {D3D12_PIPELINE_STATE_SUBOBJECT_TYPE_AS, CODE(mesh_as)},
    };
    D3D12_PIPELINE_STATE_STREAM_DESC d = {sizeof(stream) - (amplified ? 0 : sizeof(stream.as)), &stream};
    ID3D12PipelineState *pso;
    OK(ID3D12Device5_CreatePipelineState(dev, &d, &IID_ID3D12PipelineState, (void **)&pso));
    own(pso);
    ID3D12Resource *rt = begin_image(rs, pso);
    UINT constants[] = {2, 89, 0, 0};
    ID3D12GraphicsCommandList6_SetGraphicsRoot32BitConstants(list, 0, COUNT(constants), constants, 0);
    ID3D12GraphicsCommandList6_DispatchMesh(list, amplified ? 1 : 4, 1, 1);
    check_image(amplified ? "AS+MS+PS" : "MS+PS", rt, mesh_pixel, amplified ? 2 : 0);
    if (!amplified) return;

    // A counted ExecuteIndirect replaces two root constants. Only the first
    // command may run. Running the second would fill both missing quadrants.
    rt = begin_image(rs, pso);
    D3D12_INDIRECT_ARGUMENT_DESC args[] = {
        {.Type = D3D12_INDIRECT_ARGUMENT_TYPE_CONSTANT, .Constant = {0, 0, 2}},
        {.Type = D3D12_INDIRECT_ARGUMENT_TYPE_DISPATCH_MESH},
    };
    D3D12_COMMAND_SIGNATURE_DESC signature = {20, COUNT(args), args, 0};
    ID3D12CommandSignature *sig;
    OK(ID3D12Device5_CreateCommandSignature(dev, &signature, rs, &IID_ID3D12CommandSignature, (void **)&sig));
    own(sig);
    UINT records[] = {0, 1, 6, 89, 1, 1, 1, 0, 37, 1, 1, 1};
    ID3D12Resource *commands =
        buffer(D3D12_HEAP_TYPE_DEFAULT, sizeof(records), D3D12_RESOURCE_STATE_COPY_DEST);
    ID3D12GraphicsCommandList6_CopyResource(list, commands, upload(records, sizeof(records)));
    transition(commands, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_INDIRECT_ARGUMENT);
    UINT initial[] = {15, 0, 0, 0};
    ID3D12GraphicsCommandList6_SetGraphicsRoot32BitConstants(list, 0, COUNT(initial), initial, 0);
    ID3D12GraphicsCommandList6_ExecuteIndirect(list, sig, 2, commands, 8, commands, 4);
    D3D12_RECT center = {8, 8, 24, 24};
    ID3D12GraphicsCommandList6_RSSetScissorRects(list, 1, &center);
    ID3D12GraphicsCommandList6_DispatchMesh(list, 1, 1, 1);
    check_image("counted AS+MS+PS", rt, indirect_pixel, 6);
}

static ID3D12Resource *begin_draw(D3D12_GRAPHICS_PIPELINE_STATE_DESC d) {
    d.BlendState = blend();
    d.RasterizerState = raster();
    d.SampleMask = UINT_MAX;
    d.NumRenderTargets = 1;
    d.RTVFormats[0] = DXGI_FORMAT_R8G8B8A8_UNORM;
    d.SampleDesc.Count = 1;
    ID3D12PipelineState *pso;
    OK(ID3D12Device5_CreateGraphicsPipelineState(dev, &d, &IID_ID3D12PipelineState, (void **)&pso));
    own(pso);
    return begin_image(d.pRootSignature, pso);
}

static void vertices(UINT slot, const void *data, UINT size, UINT stride) {
    D3D12_VERTEX_BUFFER_VIEW vb = {va(upload(data, size)), size, stride};
    ID3D12GraphicsCommandList6_IASetVertexBuffers(list, slot, 1, &vb);
}

static void indices(const uint16_t *data, UINT size) {
    D3D12_INDEX_BUFFER_VIEW ib = {va(upload(data, size)), size, DXGI_FORMAT_R16_UINT};
    ID3D12GraphicsCommandList6_IASetIndexBuffer(list, &ib);
}

// geometry.hlsl emits two horizontal copies of an indexed strip per
// instance. The odd triangle's leading vertex and second vertex change.
// Compare pixel centers in bottom-up coordinates, including untouched rows.
static uint32_t geometry_pixel(UINT x, UINT y, UINT salt) {
    UINT copy = x / 16;
    x %= 16;
    y = N - 1 - y;
    UINT instance = y / 12;
    y %= 12;
    if (instance > 1 || x < 2 || x >= 10 || y < 2 || y >= 8) return 0;
    UINT offset = 8 * instance;
    if (6 * (2 * x - 3) + 8 * (2 * y - 3) < 96) return rgba(11 + offset, 22 + offset, 1, salt + copy);
    return rgba(22 + offset, 44 + offset, 2, salt + copy);
}

static void geometry_draw(void) {
    D3D12_ROOT_PARAMETER param = {
        .ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
        .Constants = {1, 0, 1},
        .ShaderVisibility = D3D12_SHADER_VISIBILITY_GEOMETRY,
    };
    ID3D12RootSignature *rs = root(&param, 1, D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT);
    D3D12_INPUT_ELEMENT_DESC layout[] = {
        {"POSITION", 0, DXGI_FORMAT_R32G32_FLOAT, 2, 0, D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA, 0},
        {"TAG", 0, DXGI_FORMAT_R32_UINT, 2, D3D12_APPEND_ALIGNED_ELEMENT,
         D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA, 0},
        {"SHIFT", 0, DXGI_FORMAT_R32G32_FLOAT, 5, 0, D3D12_INPUT_CLASSIFICATION_PER_INSTANCE_DATA, 1},
    };
    ID3D12Resource *rt = begin_draw((D3D12_GRAPHICS_PIPELINE_STATE_DESC){
        .pRootSignature = rs,
        .VS = CODE(gs_vs),
        .GS = CODE(gs_tri),
        .PS = CODE(gs_ps),
        .PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_TRIANGLE,
        .InputLayout = {layout, COUNT(layout)},
    });
    struct Vertex {
        float x, y;
        UINT tag;
    } v[] = {
        {9, 9, 99},           {-0.875f, -0.875f, 10}, {-0.875f, -0.5f, 20}, {-0.375f, -0.875f, 30},
        {-0.375f, -0.5f, 40},
    };
    float shift[][2] = {{0, 0}, {0, 0.75f}};
    uint16_t order[] = {99, 1, 2, 3, 4};
    vertices(2, v, sizeof(v), sizeof(v[0]));
    vertices(5, shift, sizeof(shift), sizeof(shift[0]));
    indices(order, sizeof(order));
    ID3D12GraphicsCommandList6_SetGraphicsRoot32BitConstant(list, 0, 91, 0);
    ID3D12GraphicsCommandList6_IASetPrimitiveTopology(list, D3D_PRIMITIVE_TOPOLOGY_TRIANGLESTRIP);
    ID3D12GraphicsCommandList6_DrawIndexedInstanced(list, 4, 2, 1, 0, 0);
    check_image("VS+GS+PS", rt, geometry_pixel, 91);
}

enum { TRI, TRI_GS, QUAD };

static uint32_t patch_pixel(UINT x, UINT y, UINT variant) {
    if (x < 4 || x >= 28 || y < 4 || y >= 28) return 0;
    if (variant == TRI) return rgba(255, 255, 0, 255);
    if (variant == TRI_GS) return rgba(0, 255, 255, 255);
    // Bilinear gradient on the 24x24 quad, rounded at pixel centers.
    return rgba((255 * (2 * x - 7) + 24) / 48, (255 * (2 * y - 7) + 24) / 48, 0, 255);
}

static void patch_draw(UINT variant) {
    UINT quad = variant == QUAD;
    D3D12_ROOT_PARAMETER params[] = {
        {.ParameterType = D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS, .Constants = {0, 0, 8}},
        {.ParameterType = D3D12_ROOT_PARAMETER_TYPE_SRV, .Descriptor = {0, 0}},
    };
    ID3D12RootSignature *rs =
        root(params, COUNT(params), D3D12_ROOT_SIGNATURE_FLAG_ALLOW_INPUT_ASSEMBLER_INPUT_LAYOUT);
    D3D12_INPUT_ELEMENT_DESC layout[] = {
        {"POSITION", 0, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, 0, D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA, 0},
        {"COLOR", 0, DXGI_FORMAT_R32G32B32A32_FLOAT, 0, 16, D3D12_INPUT_CLASSIFICATION_PER_VERTEX_DATA, 0},
    };
    D3D12_GRAPHICS_PIPELINE_STATE_DESC d = {
        .pRootSignature = rs,
        .VS = quad ? CODE(quad_vs) : CODE(tri_vs),
        .HS = quad ? CODE(quad_hs) : CODE(tri_hs),
        .DS = quad ? CODE(quad_ds) : CODE(tri_ds),
        .PS = CODE(tess_ps),
        .PrimitiveTopologyType = D3D12_PRIMITIVE_TOPOLOGY_TYPE_PATCH,
        .InputLayout = {layout, COUNT(layout)},
    };
    if (variant == TRI_GS) d.GS = CODE(tess_gs);
    ID3D12Resource *rt = begin_draw(d);
    // tessellation.hlsl. A triangle DS combines red from control points with
    // green from t0. The optional GS swaps red and blue. The fractional-even
    // quad instead interpolates corner colors over the full interior.
    float v[4][8];
    for (UINT i = 0; i < 4; i++) {
        float point[8] = {
            i & 1 ? 0.75f : -0.75f,    i & 2 ? -0.75f : 0.75f,     0.5f, 1,
            quad ? (float)(i & 1) : 1, quad ? (float)(i >> 1) : 0, 0,    1,
        };
        memcpy(v[i], point, sizeof(point));
    }
    vertices(0, v, sizeof(v), sizeof(v[0]));
    float params32[] = {3, 3, 3, 3, 1, 1, 1, 1};
    float srv[] = {0, 1, 0, 0};
    ID3D12GraphicsCommandList6_SetGraphicsRoot32BitConstants(list, 0, COUNT(params32), params32, 0);
    ID3D12GraphicsCommandList6_SetGraphicsRootShaderResourceView(list, 1, va(upload(srv, sizeof(srv))));
    uint16_t order[] = {0, 1, 2, 1, 3, 2};
    if (!quad) indices(order, sizeof(order));
    ID3D12GraphicsCommandList6_IASetPrimitiveTopology(
        list, quad ? D3D_PRIMITIVE_TOPOLOGY_4_CONTROL_POINT_PATCHLIST
                   : D3D_PRIMITIVE_TOPOLOGY_3_CONTROL_POINT_PATCHLIST);
    for (UINT pass = 0; pass < 2; pass++) {
        if (pass) {
            // The hull patch constant function must cull with one zero
            // outer factor. A surviving patch would overwrite with black.
            float culled[] = {0, 3, 3, 3, 0, 0, 0, 0};
            ID3D12GraphicsCommandList6_SetGraphicsRoot32BitConstants(list, 0, COUNT(culled), culled, 0);
        }
        if (quad)
            ID3D12GraphicsCommandList6_DrawInstanced(list, 4, 1, 0, 0);
        else
            ID3D12GraphicsCommandList6_DrawIndexedInstanced(list, COUNT(order), 1, 0, 0, 0);
    }
    const char *names[] = {"tri VS+HS+DS+PS", "tri VS+HS+DS+GS+PS", "quad VS+HS+DS+PS"};
    check_image(names[variant], rt, patch_pixel, variant);
}

void mainCRTStartup(void) {
    start();
    UINT64 tlas = scene();
    int corrupt = strstr(GetCommandLineA(), "--bad-sbt") != NULL;
    rays(tlas, corrupt);
    if (corrupt) {
        finish();
        ExitProcess(0);
    }
    inline_queries(tlas);
    mesh(1);
    mesh(0);
    geometry_draw();
    patch_draw(TRI);
    patch_draw(TRI_GS);
    patch_draw(QUAD);
    finish();
    say("ADVANCED PASS\n");
    ExitProcess(0);
}
