// Independent Windows D3D12 reference for gpu_buffer_views.rs. Prints adapter format
// flags and raw readbacks, including the out-of-bounds alpha discrepancy.
// Run from the fixtures directory after compiling with
// cl /EHsc buffer_views_warp.cpp d3d12.lib dxgi.lib
// For --defaults, also compile buffer_view_defaults.hlsl using the command in that file.
#include <windows.h>
#include <d3d12.h>
#include <dxgi1_4.h>
#include <wrl/client.h>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <initializer_list>

using Microsoft::WRL::ComPtr;
#define CHECK(call)                                                                                          \
    do {                                                                                                     \
        HRESULT hr_ = (call);                                                                                \
        if (FAILED(hr_)) {                                                                                   \
            std::fprintf(stderr, "%s failed (0x%08lx)\n", #call, (unsigned long)hr_);                        \
            std::exit(1);                                                                                    \
        }                                                                                                    \
    } while (0)

static ComPtr<ID3D12Resource> buffer(ID3D12Device *dev, UINT bytes, D3D12_HEAP_TYPE heap,
                                     D3D12_RESOURCE_STATES state) {
    D3D12_HEAP_PROPERTIES hp = {};
    hp.Type = heap;
    hp.CreationNodeMask = hp.VisibleNodeMask = 1;
    D3D12_RESOURCE_DESC rd = {};
    rd.Dimension = D3D12_RESOURCE_DIMENSION_BUFFER;
    rd.Width = bytes;
    rd.Height = rd.DepthOrArraySize = rd.MipLevels = rd.SampleDesc.Count = 1;
    rd.Layout = D3D12_TEXTURE_LAYOUT_ROW_MAJOR;
    if (heap == D3D12_HEAP_TYPE_DEFAULT)
        rd.Flags = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
    ComPtr<ID3D12Resource> r;
    CHECK(dev->CreateCommittedResource(&hp, D3D12_HEAP_FLAG_NONE, &rd, state, nullptr, IID_PPV_ARGS(&r)));
    return r;
}

static void transition(ID3D12GraphicsCommandList *list, ID3D12Resource *r, D3D12_RESOURCE_STATES before,
                       D3D12_RESOURCE_STATES after) {
    D3D12_RESOURCE_BARRIER b = {};
    b.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
    b.Transition = {r, 0, before, after};
    list->ResourceBarrier(1, &b);
}

static void submit(ID3D12Device *dev, ID3D12GraphicsCommandList *cmd) {
    ComPtr<ID3D12CommandQueue> q;
    D3D12_COMMAND_QUEUE_DESC qd = {};
    CHECK(dev->CreateCommandQueue(&qd, IID_PPV_ARGS(&q)));
    CHECK(cmd->Close());
    ID3D12CommandList *lists[] = {cmd};
    q->ExecuteCommandLists(1, lists);
    ComPtr<ID3D12Fence> fence;
    CHECK(dev->CreateFence(0, D3D12_FENCE_FLAG_NONE, IID_PPV_ARGS(&fence)));
    CHECK(q->Signal(fence.Get(), 1));
    CHECK(fence->SetEventOnCompletion(1, nullptr));
    CHECK(dev->GetDeviceRemovedReason());
}

static void run(ID3D12Device *dev, ID3D12RootSignature *rs, ID3D12PipelineState *pso, UINT first, UINT n,
                UINT mapping) {
    const UINT limit = 1u << 28, end = first + n, bytes = end + 16;
    const auto copyDst = D3D12_RESOURCE_STATE_COPY_DEST;
    const auto uav = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
    const auto copySrc = D3D12_RESOURCE_STATE_COPY_SOURCE;
    auto src = buffer(dev, bytes, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ);
    auto colors = buffer(dev, 16, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ);
    auto dst = buffer(dev, bytes, D3D12_HEAP_TYPE_DEFAULT, copyDst);
    auto out = buffer(dev, 16, D3D12_HEAP_TYPE_DEFAULT, copyDst);
    auto seen = buffer(dev, 96, D3D12_HEAP_TYPE_DEFAULT, uav);
    auto rb = buffer(dev, 128, D3D12_HEAP_TYPE_READBACK, copyDst);
    void *ptr;
    CHECK(src->Map(0, nullptr, &ptr));
    auto b = static_cast<unsigned char *>(ptr);
    std::memset(b + (first ? first - 1 : 0), 0, 4);
    std::memset(b + end - 2, 0, 4);
    if (first)
        b[first - 1] = 0xa5;
    b[first] = 0x11;
    b[first + 1] = 0x22;
    b[end - 1] = 0xb7;
    b[end] = 0x5a;
    if (n > limit) {
        b[first + limit - 1] = 0xab;
        b[first + limit] = 0xcd;
    }
    src->Unmap(0, nullptr);
    CHECK(colors->Map(0, nullptr, &ptr));
    std::memset(ptr, 0xa5, 16);
    static_cast<unsigned *>(ptr)[2] = 0x08906020;
    colors->Unmap(0, nullptr);

    D3D12_DESCRIPTOR_HEAP_DESC hd = {};
    hd.Type = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
    hd.NumDescriptors = 4;
    hd.Flags = D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE;
    ComPtr<ID3D12DescriptorHeap> heap;
    CHECK(dev->CreateDescriptorHeap(&hd, IID_PPV_ARGS(&heap)));
    auto cpu = heap->GetCPUDescriptorHandleForHeapStart();
    UINT step = dev->GetDescriptorHandleIncrementSize(hd.Type);
    D3D12_SHADER_RESOURCE_VIEW_DESC s = {};
    s.ViewDimension = D3D12_SRV_DIMENSION_BUFFER;
    s.Format = DXGI_FORMAT_R8_UINT;
    s.Shader4ComponentMapping = mapping;
    s.Buffer = {first, n, 0, D3D12_BUFFER_SRV_FLAG_NONE};
    dev->CreateShaderResourceView(src.Get(), &s, cpu);
    cpu.ptr += step;
    s.Format = DXGI_FORMAT_B8G8R8X8_UNORM;
    s.Shader4ComponentMapping = D3D12_ENCODE_SHADER_4_COMPONENT_MAPPING(2, 3, 0, 1);
    s.Buffer = {1, 2, 0, D3D12_BUFFER_SRV_FLAG_NONE};
    dev->CreateShaderResourceView(colors.Get(), &s, cpu);
    cpu.ptr += step;
    D3D12_UNORDERED_ACCESS_VIEW_DESC u = {};
    u.ViewDimension = D3D12_UAV_DIMENSION_BUFFER;
    u.Format = DXGI_FORMAT_R8_UINT;
    u.Buffer = {first, n, 0, 0, D3D12_BUFFER_UAV_FLAG_NONE};
    dev->CreateUnorderedAccessView(dst.Get(), nullptr, &u, cpu);
    cpu.ptr += step;
    u.Format = DXGI_FORMAT_B8G8R8A8_UNORM;
    u.Buffer = {1, 2, 0, 0, D3D12_BUFFER_UAV_FLAG_NONE};
    dev->CreateUnorderedAccessView(out.Get(), nullptr, &u, cpu);
    CHECK(dev->GetDeviceRemovedReason());

    ComPtr<ID3D12CommandAllocator> allocator;
    ComPtr<ID3D12GraphicsCommandList> cmd;
    CHECK(dev->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT, IID_PPV_ARGS(&allocator)));
    CHECK(dev->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, allocator.Get(), pso, IID_PPV_ARGS(&cmd)));
    const UINT head = first ? first - 1 : 0;
    cmd->CopyBufferRegion(dst.Get(), head, src.Get(), head, 4);
    cmd->CopyBufferRegion(dst.Get(), end - 2, src.Get(), end - 2, 4);
    cmd->CopyResource(out.Get(), colors.Get());
    transition(cmd.Get(), dst.Get(), copyDst, uav);
    transition(cmd.Get(), out.Get(), copyDst, uav);
    ID3D12DescriptorHeap *heaps[] = {heap.Get()};
    cmd->SetDescriptorHeaps(1, heaps);
    cmd->SetComputeRootSignature(rs);
    cmd->SetComputeRootDescriptorTable(0, heap->GetGPUDescriptorHandleForHeapStart());
    cmd->SetComputeRootUnorderedAccessView(1, seen->GetGPUVirtualAddress());
    cmd->Dispatch(1, 1, 1);
    transition(cmd.Get(), seen.Get(), uav, copySrc);
    transition(cmd.Get(), out.Get(), uav, copySrc);
    transition(cmd.Get(), dst.Get(), uav, copySrc);
    cmd->CopyBufferRegion(rb.Get(), 0, seen.Get(), 0, 96);
    cmd->CopyBufferRegion(rb.Get(), 96, out.Get(), 0, 16);
    cmd->CopyBufferRegion(rb.Get(), 112, dst.Get(), head, 4);
    cmd->CopyBufferRegion(rb.Get(), 116, dst.Get(), end - 2, 4);
    submit(dev, cmd.Get());
    CHECK(rb->Map(0, nullptr, &ptr));
    auto words = static_cast<unsigned *>(ptr);
    printf("first=%u count=%u mapping=%x readback=[", first, n, mapping);
    for (int i = 0; i < 30; ++i)
        printf("%s%x", i ? ", " : "", words[i]);
    puts("]");
    rb->Unmap(0, nullptr);
}

// Cross-check the missing-channel rule on every supported SRV storage format.
// The mapping must affect the valid read and leave both misses unchanged.
static void check_defaults(ID3D12Device *dev, ID3D12RootSignature *rs, ID3D12PipelineState *pso) {
    struct Group {
        UINT slot; // t0 float, t1 unsigned, t2 signed
        bool missingAlpha;
        std::initializer_list<DXGI_FORMAT> formats;
    };
    const Group groups[] = {
        {0, false, {DXGI_FORMAT_R32G32B32A32_FLOAT, DXGI_FORMAT_R16G16B16A16_FLOAT,
                    DXGI_FORMAT_R16G16B16A16_UNORM, DXGI_FORMAT_R16G16B16A16_SNORM,
                    DXGI_FORMAT_R10G10B10A2_UNORM, DXGI_FORMAT_R8G8B8A8_UNORM,
                    DXGI_FORMAT_R8G8B8A8_SNORM, DXGI_FORMAT_B8G8R8A8_UNORM}},
        {0, true, {DXGI_FORMAT_R32G32B32_FLOAT, DXGI_FORMAT_R32G32_FLOAT, DXGI_FORMAT_R11G11B10_FLOAT,
                   DXGI_FORMAT_R16G16_FLOAT, DXGI_FORMAT_R16G16_UNORM, DXGI_FORMAT_R16G16_SNORM,
                   DXGI_FORMAT_R32_FLOAT, DXGI_FORMAT_R8G8_UNORM, DXGI_FORMAT_R8G8_SNORM,
                   DXGI_FORMAT_R16_FLOAT, DXGI_FORMAT_R16_UNORM, DXGI_FORMAT_R16_SNORM,
                   DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8_SNORM, DXGI_FORMAT_B8G8R8X8_UNORM}},
        {1, false, {DXGI_FORMAT_R32G32B32A32_UINT, DXGI_FORMAT_R16G16B16A16_UINT,
                    DXGI_FORMAT_R10G10B10A2_UINT, DXGI_FORMAT_R8G8B8A8_UINT}},
        {1, true, {DXGI_FORMAT_R32G32B32_UINT, DXGI_FORMAT_R32G32_UINT, DXGI_FORMAT_R16G16_UINT,
                   DXGI_FORMAT_R32_UINT, DXGI_FORMAT_R8G8_UINT, DXGI_FORMAT_R16_UINT, DXGI_FORMAT_R8_UINT}},
        {2, false, {DXGI_FORMAT_R32G32B32A32_SINT, DXGI_FORMAT_R16G16B16A16_SINT, DXGI_FORMAT_R8G8B8A8_SINT}},
        {2, true, {DXGI_FORMAT_R32G32B32_SINT, DXGI_FORMAT_R32G32_SINT, DXGI_FORMAT_R16G16_SINT,
                   DXGI_FORMAT_R32_SINT, DXGI_FORMAT_R8G8_SINT, DXGI_FORMAT_R16_SINT, DXGI_FORMAT_R8_SINT}},
    };
    const UINT maps[] = {
        D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
        D3D12_ENCODE_SHADER_4_COMPONENT_MAPPING(0, 0, 4, 0),
        D3D12_ENCODE_SHADER_4_COMPONENT_MAPPING(0, 5, 0, 4),
        D3D12_ENCODE_SHADER_4_COMPONENT_MAPPING(4, 4, 4, 4),
        D3D12_ENCODE_SHADER_4_COMPONENT_MAPPING(5, 5, 5, 5),
    };
    const DXGI_FORMAT controls[] = {DXGI_FORMAT_R32_FLOAT, DXGI_FORMAT_R32_UINT, DXGI_FORMAT_R32_SINT};
    const UINT stride = 3 * 3 * 16, bytes = ARRAYSIZE(maps) * stride;
    auto src = buffer(dev, 64, D3D12_HEAP_TYPE_UPLOAD, D3D12_RESOURCE_STATE_GENERIC_READ);
    void *ptr;
    CHECK(src->Map(0, nullptr, &ptr));
    for (UINT i = 0; i < 16; ++i)
        static_cast<UINT *>(ptr)[i] = 0x38604021;
    src->Unmap(0, nullptr);

    D3D12_DESCRIPTOR_HEAP_DESC hd = {};
    hd.Type = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
    hd.NumDescriptors = 3 * ARRAYSIZE(maps);
    hd.Flags = D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE;
    ComPtr<ID3D12DescriptorHeap> heap;
    CHECK(dev->CreateDescriptorHeap(&hd, IID_PPV_ARGS(&heap)));
    const UINT step = dev->GetDescriptorHandleIncrementSize(hd.Type);
    UINT checked = 0;
    for (const auto &group : groups) {
        for (auto fmt : group.formats) {
            D3D12_FEATURE_DATA_FORMAT_SUPPORT f = {};
            f.Format = fmt;
            CHECK(dev->CheckFeatureSupport(D3D12_FEATURE_FORMAT_SUPPORT, &f, sizeof(f)));
            if (!(f.Support1 & D3D12_FORMAT_SUPPORT1_BUFFER) || !(f.Support1 & D3D12_FORMAT_SUPPORT1_SHADER_LOAD)) {
                std::fprintf(stderr, "WARP lacks buffer SRV support for DXGI %u\n", UINT(fmt));
                std::exit(2);
            }
            auto out = buffer(dev, bytes, D3D12_HEAP_TYPE_DEFAULT, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
            auto rb = buffer(dev, bytes, D3D12_HEAP_TYPE_READBACK, D3D12_RESOURCE_STATE_COPY_DEST);
            ComPtr<ID3D12CommandAllocator> allocator;
            ComPtr<ID3D12GraphicsCommandList> cmd;
            CHECK(dev->CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT, IID_PPV_ARGS(&allocator)));
            CHECK(dev->CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, allocator.Get(), pso, IID_PPV_ARGS(&cmd)));
            ID3D12DescriptorHeap *heaps[] = {heap.Get()};
            cmd->SetDescriptorHeaps(1, heaps);
            cmd->SetComputeRootSignature(rs);
            auto cpu = heap->GetCPUDescriptorHandleForHeapStart();
            auto gpu = heap->GetGPUDescriptorHandleForHeapStart();
            for (UINT i = 0; i < ARRAYSIZE(maps); ++i) {
                for (UINT slot = 0; slot < 3; ++slot) {
                    D3D12_SHADER_RESOURCE_VIEW_DESC s = {};
                    s.ViewDimension = D3D12_SRV_DIMENSION_BUFFER;
                    s.Format = slot == group.slot ? fmt : controls[slot];
                    s.Shader4ComponentMapping = maps[i];
                    s.Buffer.FirstElement = 1;
                    s.Buffer.NumElements = 2;
                    dev->CreateShaderResourceView(src.Get(), &s, cpu);
                    cpu.ptr += step;
                }
                cmd->SetComputeRootDescriptorTable(0, gpu);
                cmd->SetComputeRootUnorderedAccessView(1, out->GetGPUVirtualAddress() + i * stride);
                cmd->Dispatch(1, 1, 1);
                gpu.ptr += step * 3;
            }
            transition(cmd.Get(), out.Get(), D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE);
            cmd->CopyResource(rb.Get(), out.Get());
            submit(dev, cmd.Get());
            CHECK(rb->Map(0, nullptr, &ptr));
            auto identity = static_cast<UINT *>(ptr) + group.slot * 12;
            const UINT one = group.slot == 0 ? 0x3f800000u : 1u;
            const UINT channels[] = {identity[0], identity[1], identity[2], identity[3], 0, one};
            for (UINT i = 0; i < ARRAYSIZE(maps); ++i) {
                auto words = identity + i * (stride / 4);
                for (UINT j = 0; j < 12; ++j) {
                    UINT miss = j % 4 == 3 && group.missingAlpha ? one : 0;
                    UINT expected = j < 4 ? channels[(maps[i] >> (3 * j)) & 7] : miss;
                    if (words[j] != expected) {
                        std::fprintf(stderr, "DXGI %u mapping %x word %u got %08x expected %08x\n",
                                     UINT(fmt), maps[i], j, words[j], expected);
                        std::exit(1);
                    }
                }
            }
            printf("DXGI %u miss=[%x,%x,%x,%x] mappings=%u\n", UINT(fmt), identity[4], identity[5],
                   identity[6], identity[7], UINT(ARRAYSIZE(maps)));
            rb->Unmap(0, nullptr);
            ++checked;
        }
    }
    printf("Checked %u SRV formats and %u mappings per format\n", checked, UINT(ARRAYSIZE(maps)));
}

int main(int argc, char **argv) {
    const bool defaults = argc == 2 && std::strcmp(argv[1], "--defaults") == 0;
    if (argc != 1 && !defaults) {
        std::fprintf(stderr, "Usage: buffer_views_warp.exe [--defaults]\n");
        return 2;
    }
    ComPtr<IDXGIFactory4> factory;
    ComPtr<IDXGIAdapter1> warp;
    ComPtr<ID3D12Device> dev;
    CHECK(CreateDXGIFactory1(IID_PPV_ARGS(&factory)));
    CHECK(factory->EnumWarpAdapter(IID_PPV_ARGS(&warp)));
    CHECK(D3D12CreateDevice(warp.Get(), D3D_FEATURE_LEVEL_11_0, IID_PPV_ARGS(&dev)));
    DXGI_ADAPTER_DESC1 desc;
    CHECK(warp->GetDesc1(&desc));
    printf("Adapter %ls\n", desc.Description);
    bool supported = true;
    for (int id : {6, 7, 8, 28, 29, 39, 42, 62, 65, 67, 71, 85, 86, 87, 88, 91, 93}) {
        D3D12_FEATURE_DATA_FORMAT_SUPPORT f = {};
        f.Format = (DXGI_FORMAT)id;
        CHECK(dev->CheckFeatureSupport(D3D12_FEATURE_FORMAT_SUPPORT, &f, sizeof(f)));
        printf("DXGI %d Support1=%08x Support2=%08x\n", id, (unsigned)f.Support1, (unsigned)f.Support2);
        const bool buffer = f.Support1 & D3D12_FORMAT_SUPPORT1_BUFFER;
        const bool srv = buffer && (f.Support1 & D3D12_FORMAT_SUPPORT1_SHADER_LOAD);
        const bool store = buffer && (f.Support1 & D3D12_FORMAT_SUPPORT1_TYPED_UNORDERED_ACCESS_VIEW) &&
                           (f.Support2 & D3D12_FORMAT_SUPPORT2_UAV_TYPED_STORE);
        if (id == DXGI_FORMAT_R8_UINT)
            supported &= srv && store && (f.Support2 & D3D12_FORMAT_SUPPORT2_UAV_TYPED_LOAD);
        if (id == DXGI_FORMAT_B8G8R8X8_UNORM)
            supported &= srv;
        if (id == DXGI_FORMAT_B8G8R8A8_UNORM)
            supported &= store;
    }
    if (!defaults && !supported) {
        std::fprintf(stderr,
                     "This WARP needs R8_UINT reads and writes, BGRX reads and optional BGRA stores.\n");
        return 2;
    }
    static unsigned char blob[65536];
    const char *shader = defaults ? "buffer_view_defaults.cs.dxil" : "buffer_views.cs.dxil";
    FILE *file = std::fopen(shader, "rb");
    if (!file) {
        std::perror(shader);
        return 2;
    }
    size_t size = std::fread(blob, 1, sizeof(blob), file);
    std::fclose(file);
    if (!size || size == sizeof(blob))
        return 2;
    ComPtr<ID3D12RootSignature> rs;
    ComPtr<ID3D12PipelineState> pso;
    CHECK(dev->CreateRootSignature(0, blob, size, IID_PPV_ARGS(&rs)));
    D3D12_COMPUTE_PIPELINE_STATE_DESC pd = {};
    pd.pRootSignature = rs.Get();
    pd.CS = {blob, size};
    CHECK(dev->CreateComputePipelineState(&pd, IID_PPV_ARGS(&pso)));
    if (defaults) {
        check_defaults(dev.Get(), rs.Get(), pso.Get());
        return 0;
    }
    const UINT limit = 1u << 28, map = D3D12_ENCODE_SHADER_4_COMPONENT_MAPPING(0, 0, 4, 0);
    run(dev.Get(), rs.Get(), pso.Get(), 3, 64, map);
    run(dev.Get(), rs.Get(), pso.Get(), 0, limit, map);
    run(dev.Get(), rs.Get(), pso.Get(), limit + 16, 64, map);
    run(dev.Get(), rs.Get(), pso.Get(), 0, limit + 4096, map);
    run(dev.Get(), rs.Get(), pso.Get(), 3, 64, D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING);
    run(dev.Get(), rs.Get(), pso.Get(), 3, 64, D3D12_ENCODE_SHADER_4_COMPONENT_MAPPING(0, 5, 0, 4));
}
