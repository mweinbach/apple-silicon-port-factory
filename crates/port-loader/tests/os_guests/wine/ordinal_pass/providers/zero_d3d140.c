// Dynamic Win64 guest test for d3d12.dll layered device core entry points:
//   D3D12CoreRegisterLayers       (Win11 22621.1485 ord 106, RVA 0x10a90 -> d3d12core RVA 0x21760)
//   D3D12CoreGetLayeredDeviceSize (Win11 22621.1485 ord 105, RVA 0x10a40 -> d3d12core RVA 0x21650)
//   D3D12CoreCreateLayeredDevice  (Win11 22621.1485 ord 104, RVA 0x109d0 -> d3d12core RVA 0x214f0)
// Exercises built-in [NOutermost(0x0), NDXGI(0x40), Core(0xFFFFFFFF)] layers,
// genuine Metal 4-backed ID3D12Device + ID3D12Fence creation, custom Win64
// layer registration + chaining callbacks, callback code/output revalidation,
// bounded capacity, unaligned +1 buffers, and 0x4000-stride guard-page edges.
#undef _WIN32_WINNT
#include "check.h"
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#define PAGE_STRIDE 0x4000u

#define HR_OK                       ((HRESULT)0x00000000L)
#define HR_NOTIMPL                  ((HRESULT)0x80004001L)
#define HR_NOINTERFACE              ((HRESULT)0x80004002L)
#define HR_FAIL                     ((HRESULT)0x80004005L)
#define HR_UNEXPECTED               ((HRESULT)0x8000FFFFL)
#define HR_OUTOFMEMORY              ((HRESULT)0x8007000EL)
#define HR_INVALIDARG               ((HRESULT)0x80070057L)
#define HR_DXGI_ERROR_UNSUPPORTED   ((HRESULT)0x887A0004L)

#define CREATION_ARGS_SIZE          ((SIZE_T)0x30u)
#define LAYER_REG_SIZE              ((SIZE_T)0x20u)
#define LAYERED_SIZE_ERROR          ((SIZE_T)-1)

#define LAYER_ID_OUTERMOST          0x00000000u
#define LAYER_ID_DXGI               0x00000040u
#define LAYER_ID_CORE               0xFFFFFFFFu

#define BUILTIN_IDX_OUTERMOST       0u
#define BUILTIN_IDX_DXGI            1u
#define BUILTIN_IDX_CORE            2u

#define OUTERMOST_LAYER_SIZE        ((SIZE_T)0x80u)
#define DXGI_LAYER_SIZE             ((SIZE_T)0x540u)
#define CORE_LAYER_SIZE             ((SIZE_T)0x1880u)

#define MAX_CUSTOM_LAYERS           64u

#define FL_10_1                     0xA100u
#define FL_11_0                     0xB000u
#define FL_12_1                     0xC100u
#define FL_12_2                     0xC200u

typedef struct LocalGuid {
    uint32_t Data1;
    uint16_t Data2;
    uint16_t Data3;
    uint8_t  Data4[8];
} LocalGuid;

static const LocalGuid kIID_IUnknown = {
    0x00000000u, 0x0000u, 0x0000u, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};
static const LocalGuid kIID_ID3D12Device = {
    0x189819f1u, 0x1db6u, 0x4b57u, { 0xbe, 0x54, 0x18, 0x21, 0x33, 0x9b, 0x85, 0xf7 }
};
static const LocalGuid kIID_ID3D12Device1 = {
    0x77acce80u, 0x638eu, 0x4e65u, { 0x88, 0x95, 0xc1, 0xf2, 0x33, 0x86, 0x86, 0x3e }
};
static const LocalGuid kIID_ID3D12Device14 = {
    0x5f6e592du, 0xd895u, 0x44c2u, { 0x8e, 0x4a, 0x88, 0xad, 0x49, 0x26, 0xd3, 0x23 }
};
static const LocalGuid kIID_ID3D12Fence = {
    0x0a753dcfu, 0xc4d8u, 0x4b91u, { 0xad, 0xf6, 0xbe, 0x5a, 0x60, 0xd9, 0x5a, 0x76 }
};
static const LocalGuid kIID_Bogus = {
    0x11111111u, 0x2222u, 0x3333u, { 0x44, 0x44, 0x55, 0x55, 0x55, 0x55, 0x55, 0x55 }
};

typedef struct D3d12LayerRegistration {
    UINT    layer_id;                   // +0x00
    UINT    reserved;                   // +0x04
    void   *pfn_get_dependent_layers;   // +0x08
    void   *pfn_get_layered_device_size;// +0x10
    void   *pfn_create_layered_device;  // +0x18
} D3d12LayerRegistration;

typedef struct LayeredDeviceCreationArgs {
    void       *layer_memory;      // +0x00
    SIZE_T      layer_memory_size; // +0x08
    const UINT *layer_ids;         // +0x10
    const UINT *layer_indices;     // +0x18
    uint64_t    ddi_version;       // +0x20
    UINT        feature_level;     // +0x28
    UINT        reserved;          // +0x2C
} LayeredDeviceCreationArgs;

typedef struct UnknownVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const LocalGuid *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
} UnknownVtbl;
typedef struct { const UnknownVtbl *lpVtbl; } UnknownObj;

typedef struct D3d12FenceVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const LocalGuid *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    void   *slots_3_to_7[5];
    UINT64  (STDMETHODCALLTYPE *GetCompletedValue)(void *);       // slot 8
    void   *SetEventOnCompletion;                                 // slot 9
    HRESULT (STDMETHODCALLTYPE *Signal)(void *, UINT64);          // slot 10
} D3d12FenceVtbl;
typedef struct { const D3d12FenceVtbl *lpVtbl; } D3d12FenceObj;

typedef struct D3d12DeviceVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const LocalGuid *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    void   *slots_3_to_6[4];
    UINT    (STDMETHODCALLTYPE *GetNodeCount)(void *);                           // slot 7
    void   *slots_8_to_14[7];
    UINT    (STDMETHODCALLTYPE *GetDescriptorHandleIncrementSize)(void *, UINT); // slot 15
    void   *slots_16_to_35[20];
    HRESULT (STDMETHODCALLTYPE *CreateFence)(void *, UINT64, UINT, const LocalGuid *, void **); // slot 36
    HRESULT (STDMETHODCALLTYPE *GetDeviceRemovedReason)(void *);                 // slot 37
} D3d12DeviceVtbl;
typedef struct { const D3d12DeviceVtbl *lpVtbl; } D3d12DeviceObj;

typedef HRESULT (WINAPI *PfnD3D12CoreRegisterLayers)(const void *, SIZE_T);
typedef SIZE_T  (WINAPI *PfnD3D12CoreGetLayeredDeviceSize)(const void *, SIZE_T);
typedef HRESULT (WINAPI *PfnD3D12CoreCreateLayeredDevice)(const void *, SIZE_T, void *, const LocalGuid *, void **);

static PfnD3D12CoreRegisterLayers       g_register_layers = NULL;
static PfnD3D12CoreGetLayeredDeviceSize g_get_size = NULL;
static PfnD3D12CoreCreateLayeredDevice  g_create_layered = NULL;

typedef struct GuestWrapperObj {
    const UnknownVtbl *lpVtbl;
    volatile LONG      refs;
    D3d12DeviceObj    *inner;
} GuestWrapperObj;

typedef struct ForgedDeviceObj {
    const D3d12DeviceVtbl *lpVtbl;
    uint64_t               fake_refs;
    uint64_t               pad[7];
} ForgedDeviceObj;

typedef struct RawVtbl {
    uintptr_t qi;
    uintptr_t add_ref;
    uintptr_t release;
} RawVtbl;

typedef struct RawComObj {
    const RawVtbl *lpVtbl;
} RawComObj;

static volatile LONG g_custom_size_calls = 0;
static volatile LONG g_custom_create_calls = 0;
static volatile LONG g_guest_wrapper_releases = 0;
static GuestWrapperObj g_guest_wrapper;
static int g_reval_mode = 0;
static void *g_reval_override_obj = NULL;
static BYTE *g_reval_out_page = NULL;

static HRESULT STDMETHODCALLTYPE guest_wrapper_qi(
    void *self,
    const LocalGuid *riid,
    void **out_obj
) {
    (void)self;
    (void)riid;
    if (out_obj != NULL) {
        *out_obj = NULL;
    }
    return HR_NOINTERFACE;
}

static ULONG STDMETHODCALLTYPE guest_wrapper_addref(void *self) {
    GuestWrapperObj *obj = (GuestWrapperObj *)self;
    return (ULONG)InterlockedIncrement(&obj->refs);
}

static ULONG STDMETHODCALLTYPE guest_wrapper_release(void *self) {
    GuestWrapperObj *obj = (GuestWrapperObj *)self;
    InterlockedIncrement(&g_guest_wrapper_releases);
    LONG remaining = InterlockedDecrement(&obj->refs);
    if (remaining == 0 && obj->inner != NULL) {
        D3d12DeviceObj *inner = obj->inner;
        obj->inner = NULL;
        inner->lpVtbl->Release(inner);
    }
    return (ULONG)remaining;
}

static const UnknownVtbl kGuestWrapperVtbl = {
    guest_wrapper_qi,
    guest_wrapper_addref,
    guest_wrapper_release,
};

static HRESULT WINAPI custom_get_deps(UINT layer_id, SIZE_T *num_layers, UINT *layers) {
    (void)layer_id;
    (void)layers;
    if (num_layers != NULL) {
        *num_layers = 0u;
    }
    return HR_OK;
}

static SIZE_T WINAPI custom_get_size(UINT layer_id, const void *args, SIZE_T size) {
    if (layer_id != 0x20u || size != CREATION_ARGS_SIZE) {
        return LAYERED_SIZE_ERROR;
    }
    InterlockedIncrement(&g_custom_size_calls);
    SIZE_T inner = g_get_size(args, size);
    if (inner == LAYERED_SIZE_ERROR) {
        return LAYERED_SIZE_ERROR;
    }
    return inner + (SIZE_T)0x100u;
}

static HRESULT WINAPI custom_create_device(
    UINT layer_id,
    const void *args,
    SIZE_T size,
    void *outer,
    const LocalGuid *riid,
    void **out_device
) {
    if (layer_id != 0x20u || size != CREATION_ARGS_SIZE) {
        return HR_INVALIDARG;
    }
    InterlockedIncrement(&g_custom_create_calls);
    return g_create_layered(args, size, outer, riid, out_device);
}

static SIZE_T WINAPI recursive_get_size(UINT layer_id, const void *args, SIZE_T size) {
    (void)layer_id;
    (void)args;
    (void)size;
    static const UINT rec_ids[1] = { 0x21u };
    static const UINT rec_idx[1] = { 4u };
    LayeredDeviceCreationArgs loop_args;
    memset(&loop_args, 0, sizeof(loop_args));
    loop_args.layer_ids = rec_ids;
    loop_args.layer_indices = rec_idx;
    return g_get_size(&loop_args, CREATION_ARGS_SIZE);
}

static HRESULT WINAPI recursive_create_device(
    UINT layer_id,
    const void *args,
    SIZE_T size,
    void *outer,
    const LocalGuid *riid,
    void **out_device
) {
    (void)layer_id;
    (void)args;
    (void)size;
    static const UINT rec_ids[1] = { 0x21u };
    static const UINT rec_idx[1] = { 4u };
    LayeredDeviceCreationArgs loop_args;
    memset(&loop_args, 0, sizeof(loop_args));
    loop_args.layer_ids = rec_ids;
    loop_args.layer_indices = rec_idx;
    return g_create_layered(&loop_args, CREATION_ARGS_SIZE, outer, riid, out_device);
}

static HRESULT WINAPI reval_protect_create_device(
    UINT layer_id,
    const void *args,
    SIZE_T size,
    void *outer,
    const LocalGuid *riid,
    void **out_device
) {
    if (layer_id != 0x23u || size != CREATION_ARGS_SIZE) {
        return HR_INVALIDARG;
    }
    HRESULT hr = HR_OK;
    if (g_reval_mode == 0) {
        hr = g_create_layered(args, size, outer, riid, out_device);
    } else if (g_reval_mode == 1) {
        D3d12DeviceObj *inner = NULL;
        hr = g_create_layered(args, size, outer, riid, (void **)&inner);
        if (hr == HR_OK) {
            g_guest_wrapper.lpVtbl = &kGuestWrapperVtbl;
            g_guest_wrapper.refs = 1;
            g_guest_wrapper.inner = inner;
            *out_device = &g_guest_wrapper;
        }
    } else {
        *out_device = g_reval_override_obj;
    }
    if (g_reval_out_page != NULL) {
        DWORD old_prot = 0;
        VirtualProtect(g_reval_out_page, PAGE_STRIDE, PAGE_NOACCESS, &old_prot);
    }
    return hr;
}

int main(void) {
    CHECK(sizeof(D3d12LayerRegistration) == LAYER_REG_SIZE);
    CHECK(sizeof(LayeredDeviceCreationArgs) == CREATION_ARGS_SIZE);

    HMODULE d3d12 = LoadLibraryA("d3d12.dll");
    CHECK(d3d12 != NULL);

    g_register_layers = (PfnD3D12CoreRegisterLayers)(void *)GetProcAddress(
        d3d12, "D3D12CoreRegisterLayers");
    g_get_size = (PfnD3D12CoreGetLayeredDeviceSize)(void *)GetProcAddress(
        d3d12, "D3D12CoreGetLayeredDeviceSize");
    g_create_layered = (PfnD3D12CoreCreateLayeredDevice)(void *)GetProcAddress(
        d3d12, "D3D12CoreCreateLayeredDevice");
    CHECK(g_register_layers && g_get_size && g_create_layered);

    // 1. Built-in layer sizing and argument validation.
    const UINT builtin_ids[3] = { LAYER_ID_OUTERMOST, LAYER_ID_DXGI, LAYER_ID_CORE };
    const UINT builtin_idx[3] = { BUILTIN_IDX_OUTERMOST, BUILTIN_IDX_DXGI, BUILTIN_IDX_CORE };
    LayeredDeviceCreationArgs base;
    memset(&base, 0, sizeof(base));
    base.layer_ids = builtin_ids;
    base.layer_indices = builtin_idx;
    base.ddi_version = 0x000C000A00000000ull;
    base.feature_level = FL_11_0;

    CHECK(g_get_size(NULL, CREATION_ARGS_SIZE) == LAYERED_SIZE_ERROR);
    CHECK(g_get_size(&base, 0u) == LAYERED_SIZE_ERROR);
    CHECK(g_get_size(&base, CREATION_ARGS_SIZE - 1u) == LAYERED_SIZE_ERROR);
    CHECK(g_get_size(&base, CREATION_ARGS_SIZE + 1u) == LAYERED_SIZE_ERROR);

    LayeredDeviceCreationArgs bad = base;
    bad.layer_ids = NULL;
    CHECK(g_get_size(&bad, CREATION_ARGS_SIZE) == LAYERED_SIZE_ERROR);
    bad = base;
    bad.layer_indices = NULL;
    CHECK(g_get_size(&bad, CREATION_ARGS_SIZE) == LAYERED_SIZE_ERROR);
    const UINT oob_idx[1] = { 999999u };
    bad = base;
    bad.layer_indices = oob_idx;
    CHECK(g_get_size(&bad, CREATION_ARGS_SIZE) == LAYERED_SIZE_ERROR);

    // Mismatched (layer_id, layer_index) pair rejected.
    const UINT mismatch_ids[3] = { LAYER_ID_DXGI, LAYER_ID_DXGI, LAYER_ID_CORE };
    LayeredDeviceCreationArgs mismatch = base;
    mismatch.layer_ids = mismatch_ids;
    CHECK(g_get_size(&mismatch, CREATION_ARGS_SIZE) == LAYERED_SIZE_ERROR);

    // Unaligned +1 byte 48-byte args buffer: full [0x0, 0x40, 0xFFFFFFFF] stack.
    BYTE unaligned_args[CREATION_ARGS_SIZE + 2];
    memset(unaligned_args, 0xAA, sizeof(unaligned_args));
    memcpy(unaligned_args + 1, &base, sizeof(base));
    CHECK(g_get_size(unaligned_args + 1, CREATION_ARGS_SIZE) ==
          (OUTERMOST_LAYER_SIZE + DXGI_LAYER_SIZE + CORE_LAYER_SIZE));
    CHECK(unaligned_args[0] == 0xAA && unaligned_args[CREATION_ARGS_SIZE + 1] == 0xAA);

    LayeredDeviceCreationArgs dxgi_only = base;
    dxgi_only.layer_ids = builtin_ids + 1;
    dxgi_only.layer_indices = builtin_idx + 1;
    CHECK(g_get_size(&dxgi_only, CREATION_ARGS_SIZE) == (DXGI_LAYER_SIZE + CORE_LAYER_SIZE));

    LayeredDeviceCreationArgs core_only = base;
    core_only.layer_ids = builtin_ids + 2;
    core_only.layer_indices = builtin_idx + 2;
    CHECK(g_get_size(&core_only, CREATION_ARGS_SIZE) == CORE_LAYER_SIZE);

    // 2. D3D12CoreCreateLayeredDevice negative validation.
    CHECK(g_create_layered(&base, CREATION_ARGS_SIZE, NULL, &kIID_ID3D12Device, NULL) ==
          HR_UNEXPECTED);

    BYTE unaligned_out[sizeof(void *) + 2];
    memset(unaligned_out, 0xCC, sizeof(unaligned_out));
    void *sentinel = (void *)(uintptr_t)0x12345678u;
    memcpy(unaligned_out + 1, &sentinel, sizeof(sentinel));
    CHECK(g_create_layered(NULL, CREATION_ARGS_SIZE, NULL, &kIID_ID3D12Device,
                           (void **)(unaligned_out + 1)) == HR_INVALIDARG);
    void *out_val = sentinel;
    memcpy(&out_val, unaligned_out + 1, sizeof(out_val));
    CHECK(out_val == NULL);
    CHECK(unaligned_out[0] == 0xCC && unaligned_out[sizeof(void *) + 1] == 0xCC);

    void *dev_ptr = sentinel;
    CHECK(g_create_layered(&base, CREATION_ARGS_SIZE - 4u, NULL, &kIID_ID3D12Device, &dev_ptr) ==
          HR_INVALIDARG && dev_ptr == NULL);
    CHECK(g_create_layered(&base, CREATION_ARGS_SIZE, NULL, NULL, &dev_ptr) ==
          HR_INVALIDARG && dev_ptr == NULL);
    CHECK(g_create_layered(&bad, CREATION_ARGS_SIZE, NULL, &kIID_ID3D12Device, &dev_ptr) ==
          HR_INVALIDARG && dev_ptr == NULL);
    CHECK(g_create_layered(&mismatch, CREATION_ARGS_SIZE, NULL, &kIID_ID3D12Device, &dev_ptr) ==
          HR_INVALIDARG && dev_ptr == NULL);

    // Outermost rejects non-null pOuter and pre-populated layer_memory.
    uint64_t dummy_outer = 0;
    CHECK(g_create_layered(&base, CREATION_ARGS_SIZE, &dummy_outer, &kIID_ID3D12Device, &dev_ptr) ==
          HR_INVALIDARG && dev_ptr == NULL);
    LayeredDeviceCreationArgs bad_outer = base;
    bad_outer.layer_memory = &dummy_outer;
    CHECK(g_create_layered(&bad_outer, CREATION_ARGS_SIZE, NULL, &kIID_ID3D12Device, &dev_ptr) ==
          HR_INVALIDARG && dev_ptr == NULL);

    // Direct inner built-in layers reject with E_UNEXPECTED.
    CHECK(g_create_layered(&dxgi_only, CREATION_ARGS_SIZE, NULL, &kIID_ID3D12Device, &dev_ptr) ==
          HR_UNEXPECTED && dev_ptr == NULL);
    CHECK(g_create_layered(&core_only, CREATION_ARGS_SIZE, NULL, &kIID_ID3D12Device, &dev_ptr) ==
          HR_UNEXPECTED && dev_ptr == NULL);

    // Feature level validation.
    LayeredDeviceCreationArgs bad_fl = base;
    bad_fl.feature_level = 0xDEADBEEFu;
    CHECK(g_create_layered(&bad_fl, CREATION_ARGS_SIZE, NULL, &kIID_ID3D12Device, &dev_ptr) ==
          HR_INVALIDARG && dev_ptr == NULL);
    bad_fl.feature_level = FL_10_1;
    CHECK(g_create_layered(&bad_fl, CREATION_ARGS_SIZE, NULL, &kIID_ID3D12Device, &dev_ptr) ==
          HR_DXGI_ERROR_UNSUPPORTED && dev_ptr == NULL);
    bad_fl.feature_level = FL_12_2;
    CHECK(g_create_layered(&bad_fl, CREATION_ARGS_SIZE, NULL, &kIID_ID3D12Device, &dev_ptr) ==
          HR_DXGI_ERROR_UNSUPPORTED && dev_ptr == NULL);

    // 3. Guard-page boundary checks with 0x4000 stride.
    BYTE *region = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 4u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(region != NULL);
    BYTE *rw_page    = region;
    BYTE *guard      = region + PAGE_STRIDE;
    BYTE *code_page  = region + PAGE_STRIDE * 2u;
    BYTE *out_page   = region + PAGE_STRIDE * 3u;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    rw_page[0] = 0xCCu;

    // Args straddling guard by 1 byte rejected without fault.
    BYTE *straddle_args = guard - (CREATION_ARGS_SIZE - 1u);
    CHECK(g_get_size(straddle_args, CREATION_ARGS_SIZE) == LAYERED_SIZE_ERROR);
    CHECK(g_create_layered(straddle_args, CREATION_ARGS_SIZE, NULL, &kIID_ID3D12Device, &dev_ptr) ==
          HR_INVALIDARG && dev_ptr == NULL);

    // Args placed cleanly at guard - 0x30 succeed.
    BYTE *edge_args = guard - CREATION_ARGS_SIZE;
    memcpy(edge_args, &base, sizeof(base));
    CHECK(g_get_size(edge_args, CREATION_ARGS_SIZE) ==
          (OUTERMOST_LAYER_SIZE + DXGI_LAYER_SIZE + CORE_LAYER_SIZE));

    // pLayerIds / pLayerIndices straddling guard rejected without fault.
    LayeredDeviceCreationArgs edge_ids_bad = base;
    edge_ids_bad.layer_ids = (const UINT *)(guard - 3u);
    CHECK(g_get_size(&edge_ids_bad, CREATION_ARGS_SIZE) == LAYERED_SIZE_ERROR);
    CHECK(g_create_layered(&edge_ids_bad, CREATION_ARGS_SIZE, NULL, &kIID_ID3D12Device, &dev_ptr) ==
          HR_INVALIDARG);

    LayeredDeviceCreationArgs edge_idx_bad = base;
    edge_idx_bad.layer_indices = (const UINT *)(guard - 3u);
    CHECK(g_get_size(&edge_idx_bad, CREATION_ARGS_SIZE) == LAYERED_SIZE_ERROR);
    CHECK(g_create_layered(&edge_idx_bad, CREATION_ARGS_SIZE, NULL, &kIID_ID3D12Device, &dev_ptr) ==
          HR_INVALIDARG);

    // Leaf 0xFFFFFFFF right at guard - 4 succeeds without reading guard.
    UINT *leaf_id_edge = (UINT *)(guard - 4u);
    UINT *leaf_idx_edge = (UINT *)(guard - 8u);
    *leaf_id_edge = LAYER_ID_CORE;
    *leaf_idx_edge = BUILTIN_IDX_CORE;
    LayeredDeviceCreationArgs edge_leaf = base;
    edge_leaf.layer_ids = leaf_id_edge;
    edge_leaf.layer_indices = leaf_idx_edge;
    CHECK(g_get_size(&edge_leaf, CREATION_ARGS_SIZE) == CORE_LAYER_SIZE);

    // riid straddling guard -> E_INVALIDARG; ppDevice straddling guard -> E_UNEXPECTED.
    CHECK(g_create_layered(&base, CREATION_ARGS_SIZE, NULL,
                           (const LocalGuid *)(guard - (sizeof(LocalGuid) - 1u)), &dev_ptr) ==
          HR_INVALIDARG && dev_ptr == NULL);
    CHECK(g_create_layered(&base, CREATION_ARGS_SIZE, NULL, &kIID_ID3D12Device,
                           (void **)(guard - (sizeof(void *) - 1u))) == HR_UNEXPECTED);

    // 4. D3D12CoreRegisterLayers validation, atomic batching, and custom callbacks.
    CHECK(g_register_layers(NULL, 0u) == HR_OK);
    CHECK(g_register_layers(guard, 0u) == HR_OK);
    CHECK(g_register_layers(NULL, 1u) == HR_INVALIDARG);
    CHECK(g_register_layers(guard - (LAYER_REG_SIZE - 1u), 1u) == HR_INVALIDARG);
    CHECK(g_register_layers(&base, (SIZE_T)-1) == HR_OUTOFMEMORY);

    D3d12LayerRegistration custom_reg;
    memset(&custom_reg, 0, sizeof(custom_reg));
    custom_reg.layer_id = 0x20u;
    custom_reg.pfn_get_dependent_layers = (void *)custom_get_deps;
    custom_reg.pfn_get_layered_device_size = (void *)custom_get_size;
    custom_reg.pfn_create_layered_device = (void *)custom_create_device;

    // Atomic batch rollback: valid + built-in collision -> E_NOTIMPL, nothing added.
    D3d12LayerRegistration bad_batch[2];
    bad_batch[0] = custom_reg;
    bad_batch[1] = custom_reg;
    bad_batch[1].layer_id = LAYER_ID_CORE;
    CHECK(g_register_layers(bad_batch, 2u) == HR_NOTIMPL);

    // Atomic batch rollback: valid + NULL callback -> E_INVALIDARG, nothing added.
    bad_batch[1] = custom_reg;
    bad_batch[1].layer_id = 0x25u;
    bad_batch[1].pfn_create_layered_device = NULL;
    CHECK(g_register_layers(bad_batch, 2u) == HR_INVALIDARG);

    // Slot 3 is still empty after rolled-back batches.
    const UINT probe_slot3_ids[1] = { 0x20u };
    const UINT probe_slot3_idx[1] = { 3u };
    LayeredDeviceCreationArgs probe_slot3 = base;
    probe_slot3.layer_ids = probe_slot3_ids;
    probe_slot3.layer_indices = probe_slot3_idx;
    CHECK(g_get_size(&probe_slot3, CREATION_ARGS_SIZE) == LAYERED_SIZE_ERROR);

    // Register custom wrapper layer 0x20 via unaligned +1 byte buffer -> slot 3.
    BYTE unaligned_reg[LAYER_REG_SIZE + 2];
    memset(unaligned_reg, 0xBB, sizeof(unaligned_reg));
    memcpy(unaligned_reg + 1, &custom_reg, sizeof(custom_reg));
    CHECK(g_register_layers(unaligned_reg + 1, 1u) == HR_OK);
    // Exact duplicate is idempotent.
    CHECK(g_register_layers(unaligned_reg + 1, 1u) == HR_OK);
    CHECK(unaligned_reg[0] == 0xBB && unaligned_reg[LAYER_REG_SIZE + 1] == 0xBB);

    // Custom layer [0x20, 0x0, 0x40, 0xFFFFFFFF] at [3, 0, 1, 2] chains into built-in size.
    const UINT wrap_ids[4] = { 0x20u, LAYER_ID_OUTERMOST, LAYER_ID_DXGI, LAYER_ID_CORE };
    const UINT wrap_idx[4] = { 3u, BUILTIN_IDX_OUTERMOST, BUILTIN_IDX_DXGI, BUILTIN_IDX_CORE };
    LayeredDeviceCreationArgs wrap_args = base;
    wrap_args.layer_ids = wrap_ids;
    wrap_args.layer_indices = wrap_idx;
    CHECK(g_get_size(&wrap_args, CREATION_ARGS_SIZE) ==
          ((SIZE_T)0x100u + OUTERMOST_LAYER_SIZE + DXGI_LAYER_SIZE + CORE_LAYER_SIZE));
    CHECK(g_custom_size_calls == 1);

    // Custom layer between 0x0 and 0x40 also sums accurately, but fails CreateLayeredDevice honestly.
    const UINT mid_ids[4] = { LAYER_ID_OUTERMOST, 0x20u, LAYER_ID_DXGI, LAYER_ID_CORE };
    const UINT mid_idx[4] = { BUILTIN_IDX_OUTERMOST, 3u, BUILTIN_IDX_DXGI, BUILTIN_IDX_CORE };
    LayeredDeviceCreationArgs mid_args = base;
    mid_args.layer_ids = mid_ids;
    mid_args.layer_indices = mid_idx;
    CHECK(g_get_size(&mid_args, CREATION_ARGS_SIZE) ==
          (OUTERMOST_LAYER_SIZE + (SIZE_T)0x100u + DXGI_LAYER_SIZE + CORE_LAYER_SIZE));
    CHECK(g_custom_size_calls == 2);
    CHECK(g_create_layered(&mid_args, CREATION_ARGS_SIZE, NULL, &kIID_ID3D12Device, &dev_ptr) ==
          HR_UNEXPECTED && dev_ptr == NULL);

    // Register self-recursive layer 0x21 -> slot 4: hits recursion cap cleanly.
    D3d12LayerRegistration rec_reg;
    memset(&rec_reg, 0, sizeof(rec_reg));
    rec_reg.layer_id = 0x21u;
    rec_reg.pfn_get_dependent_layers = (void *)custom_get_deps;
    rec_reg.pfn_get_layered_device_size = (void *)recursive_get_size;
    rec_reg.pfn_create_layered_device = (void *)recursive_create_device;
    CHECK(g_register_layers(&rec_reg, 1u) == HR_OK);
    const UINT rec_ids[1] = { 0x21u };
    const UINT rec_idx[1] = { 4u };
    LayeredDeviceCreationArgs rec_args = base;
    rec_args.layer_ids = rec_ids;
    rec_args.layer_indices = rec_idx;
    CHECK(g_get_size(&rec_args, CREATION_ARGS_SIZE) == LAYERED_SIZE_ERROR);
    CHECK(g_create_layered(&rec_args, CREATION_ARGS_SIZE, NULL, &kIID_ID3D12Device, &dev_ptr) ==
          HR_UNEXPECTED && dev_ptr == NULL);

    // Callback revalidation #1: register layer 0x22 -> slot 5 pointing at code_page,
    // then revoke code_page to PAGE_NOACCESS before invoking.
    D3d12LayerRegistration volatile_reg;
    memset(&volatile_reg, 0, sizeof(volatile_reg));
    volatile_reg.layer_id = 0x22u;
    volatile_reg.pfn_get_dependent_layers = code_page;
    volatile_reg.pfn_get_layered_device_size = code_page;
    volatile_reg.pfn_create_layered_device = code_page;
    CHECK(g_register_layers(&volatile_reg, 1u) == HR_INVALIDARG);
    CHECK(VirtualProtect(code_page, PAGE_STRIDE, PAGE_EXECUTE_READ, &old_prot));
    CHECK(g_register_layers(&volatile_reg, 1u) == HR_OK);
    CHECK(VirtualProtect(code_page, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    const UINT vol_ids[1] = { 0x22u };
    const UINT vol_idx[1] = { 5u };
    LayeredDeviceCreationArgs vol_args = base;
    vol_args.layer_ids = vol_ids;
    vol_args.layer_indices = vol_idx;
    CHECK(g_get_size(&vol_args, CREATION_ARGS_SIZE) == LAYERED_SIZE_ERROR);
    CHECK(g_create_layered(&vol_args, CREATION_ARGS_SIZE, NULL, &kIID_ID3D12Device, &dev_ptr) ==
          HR_INVALIDARG && dev_ptr == NULL);

    // Register output-page revalidation layer 0x23 -> slot 6.
    D3d12LayerRegistration reval_reg;
    memset(&reval_reg, 0, sizeof(reval_reg));
    reval_reg.layer_id = 0x23u;
    reval_reg.pfn_get_dependent_layers = (void *)custom_get_deps;
    reval_reg.pfn_get_layered_device_size = (void *)custom_get_size;
    reval_reg.pfn_create_layered_device = (void *)reval_protect_create_device;
    CHECK(g_register_layers(&reval_reg, 1u) == HR_OK);

    // 5. Genuine Metal 4-backed ID3D12Device creation (direct, wrapped, and revalidated).
    dev_ptr = sentinel;
    HRESULT qi_hr = g_create_layered(&base, CREATION_ARGS_SIZE, NULL, &kIID_Bogus, &dev_ptr);
    CHECK((qi_hr == HR_NOINTERFACE || qi_hr == HR_DXGI_ERROR_UNSUPPORTED) && dev_ptr == NULL);

    memcpy(unaligned_args + 1, &base, sizeof(base));
    HRESULT dev_hr = g_create_layered(
        unaligned_args + 1,
        CREATION_ARGS_SIZE,
        NULL,
        &kIID_ID3D12Device,
        (void **)(unaligned_out + 1));
    CHECK(dev_hr == HR_OK || dev_hr == HR_DXGI_ERROR_UNSUPPORTED);
    if (dev_hr == HR_OK) {
        D3d12DeviceObj *dev = NULL;
        memcpy(&dev, unaligned_out + 1, sizeof(dev));
        CHECK(dev != NULL);
        CHECK(dev->lpVtbl->GetNodeCount(dev) == 1u);
        CHECK(dev->lpVtbl->GetDescriptorHandleIncrementSize(dev, 0u) == 24u);
        CHECK(dev->lpVtbl->GetDescriptorHandleIncrementSize(dev, 2u) == 32u);
        CHECK(dev->lpVtbl->GetDeviceRemovedReason(dev) == HR_OK);

        // Real MTLSharedEvent-backed ID3D12Fence creation & signaling.
        D3d12FenceObj *fence = NULL;
        CHECK(dev->lpVtbl->CreateFence(dev, 7ull, 0u, &kIID_ID3D12Fence, (void **)&fence) == HR_OK &&
              fence != NULL);
        CHECK(fence->lpVtbl->GetCompletedValue(fence) == 7ull);
        CHECK(fence->lpVtbl->Signal(fence, 42ull) == HR_OK);
        CHECK(fence->lpVtbl->GetCompletedValue(fence) == 42ull);
        CHECK(fence->lpVtbl->Release(fence) == 0u);

        // QueryInterface across the ID3D12Device inheritance chain.
        UnknownObj *dev1 = NULL;
        CHECK(dev->lpVtbl->QueryInterface(dev, &kIID_ID3D12Device1, (void **)&dev1) == HR_OK &&
              dev1 != NULL);
        dev1->lpVtbl->Release(dev1);

        UnknownObj *dev14 = NULL;
        CHECK(dev->lpVtbl->QueryInterface(dev, &kIID_ID3D12Device14, (void **)&dev14) == HR_OK &&
              dev14 != NULL);
        dev14->lpVtbl->Release(dev14);

        UnknownObj *unk = NULL;
        CHECK(dev->lpVtbl->QueryInterface(dev, &kIID_IUnknown, (void **)&unk) == HR_OK &&
              unk != NULL);
        unk->lpVtbl->Release(unk);

        // Custom wrapper layer [0x20, 0x0, 0x40, 0xFFFFFFFF] creates real ID3D12Device.
        LayeredDeviceCreationArgs wrap_fl12 = wrap_args;
        wrap_fl12.feature_level = FL_12_1;
        D3d12DeviceObj *wrapped_dev = NULL;
        CHECK(g_create_layered(
                  &wrap_fl12, CREATION_ARGS_SIZE, NULL, &kIID_ID3D12Device,
                  (void **)&wrapped_dev) == HR_OK);
        CHECK(wrapped_dev == dev);
        CHECK(g_custom_create_calls == 1);
        CHECK(wrapped_dev->lpVtbl->Release(wrapped_dev) == 1u);

        // Callback revalidation #2a: callback protects out_page to PAGE_NOACCESS after
        // creating real runtime-owned Metal device -> outer call releases it cleanly
        // via private runtime ownership and returns E_UNEXPECTED.
        void **out_slot = (void **)out_page;
        *out_slot = sentinel;
        g_reval_mode = 0;
        g_reval_override_obj = NULL;
        g_reval_out_page = out_page;
        const UINT reval_ids[4] = { 0x23u, LAYER_ID_OUTERMOST, LAYER_ID_DXGI, LAYER_ID_CORE };
        const UINT reval_idx[4] = { 6u, BUILTIN_IDX_OUTERMOST, BUILTIN_IDX_DXGI, BUILTIN_IDX_CORE };
        LayeredDeviceCreationArgs reval_args = base;
        reval_args.layer_ids = reval_ids;
        reval_args.layer_indices = reval_idx;
        CHECK(g_create_layered(
                  &reval_args, CREATION_ARGS_SIZE, NULL, &kIID_ID3D12Device, out_slot) ==
              HR_UNEXPECTED);
        g_reval_out_page = NULL;
        CHECK(VirtualProtect(out_page, PAGE_STRIDE, PAGE_READWRITE, &old_prot));
        CHECK(*out_slot == NULL);

        // Callback revalidation #2b: callback wraps nested Metal device in a real
        // guest COM object and revokes out_page -> outer call invokes validated guest
        // Release, which releases the inner Metal device without leaking.
        *out_slot = sentinel;
        g_reval_mode = 1;
        g_reval_out_page = out_page;
        CHECK(g_create_layered(
                  &reval_args, CREATION_ARGS_SIZE, NULL, &kIID_ID3D12Device, out_slot) ==
              HR_UNEXPECTED);
        g_reval_out_page = NULL;
        CHECK(VirtualProtect(out_page, PAGE_STRIDE, PAGE_READWRITE, &old_prot));
        CHECK(*out_slot == NULL);
        CHECK(g_guest_wrapper_releases == 1);
        CHECK(g_guest_wrapper.refs == 0);
        CHECK(g_guest_wrapper.inner == NULL);

        // Callback revalidation #2c: forged guest object copying runtime Device vtable
        // is rejected safely (never passed to runtime Device Release).
        ForgedDeviceObj forged_dev;
        memset(&forged_dev, 0, sizeof(forged_dev));
        forged_dev.lpVtbl = dev->lpVtbl;
        forged_dev.fake_refs = 1ull;
        *out_slot = sentinel;
        g_reval_mode = 2;
        g_reval_override_obj = &forged_dev;
        g_reval_out_page = out_page;
        CHECK(g_create_layered(
                  &reval_args, CREATION_ARGS_SIZE, NULL, &kIID_ID3D12Device, out_slot) ==
              HR_UNEXPECTED);
        g_reval_out_page = NULL;
        CHECK(VirtualProtect(out_page, PAGE_STRIDE, PAGE_READWRITE, &old_prot));
        CHECK(*out_slot == NULL);
        CHECK(forged_dev.fake_refs == 1ull);

        // Callback revalidation #2d: non-executable (RW) and guard (NOACCESS) vtable
        // Release pointers are rejected without jumping to guessed vtable targets.
        RawVtbl nonexec_vtbl = {
            (uintptr_t)rw_page,
            (uintptr_t)rw_page,
            (uintptr_t)rw_page,
        };
        RawComObj nonexec_obj = { &nonexec_vtbl };
        *out_slot = sentinel;
        g_reval_mode = 2;
        g_reval_override_obj = &nonexec_obj;
        g_reval_out_page = out_page;
        CHECK(g_create_layered(
                  &reval_args, CREATION_ARGS_SIZE, NULL, &kIID_ID3D12Device, out_slot) ==
              HR_UNEXPECTED);
        g_reval_out_page = NULL;
        CHECK(VirtualProtect(out_page, PAGE_STRIDE, PAGE_READWRITE, &old_prot));
        CHECK(*out_slot == NULL);

        RawVtbl guard_vtbl = {
            (uintptr_t)guard,
            (uintptr_t)guard,
            (uintptr_t)guard,
        };
        RawComObj guard_obj = { &guard_vtbl };
        *out_slot = sentinel;
        g_reval_mode = 2;
        g_reval_override_obj = &guard_obj;
        g_reval_out_page = out_page;
        CHECK(g_create_layered(
                  &reval_args, CREATION_ARGS_SIZE, NULL, &kIID_ID3D12Device, out_slot) ==
              HR_UNEXPECTED);
        g_reval_out_page = NULL;
        g_reval_mode = 0;
        g_reval_override_obj = NULL;
        CHECK(VirtualProtect(out_page, PAGE_STRIDE, PAGE_READWRITE, &old_prot));
        CHECK(*out_slot == NULL);

        // Final Release returns 0, proving zero leaked references across all paths.
        CHECK(dev->lpVtbl->Release(dev) == 0u);
    }

    // 6. Bounded custom-layer capacity check (4 already registered at slots 3..6).
    for (UINT i = 4u; i < MAX_CUSTOM_LAYERS; ++i) {
        D3d12LayerRegistration fill = custom_reg;
        fill.layer_id = 0x100u + i;
        CHECK(g_register_layers(&fill, 1u) == HR_OK);
    }
    // Duplicate of existing entry still succeeds at capacity; 65th unique returns E_OUTOFMEMORY.
    CHECK(g_register_layers(&custom_reg, 1u) == HR_OK);
    D3d12LayerRegistration extra = custom_reg;
    extra.layer_id = 0x9999u;
    CHECK(g_register_layers(&extra, 1u) == HR_OUTOFMEMORY);

    CHECK(VirtualProtect(code_page, PAGE_STRIDE, PAGE_READWRITE, &old_prot));
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_READWRITE, &old_prot));
    CHECK(VirtualFree(region, 0, MEM_RELEASE));
    puts("PASS zero_d3d140");
    return 0;
}
