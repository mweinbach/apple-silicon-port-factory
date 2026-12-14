// Dynamic Win64 guest test for d3d11.dll layered device core entry points:
//   D3D11CoreGetLayeredDeviceSize (ord 20, RVA 0x17000)
//   D3D11CoreCreateLayeredDevice  (ord 19, RVA 0x17140)
// Exercises built-in [NOutermost(0x0), NDXGI(0x40), Core(0xFFFFFFFF)] layers,
// genuine D3D11/DXGI COM device creation, and 0x4000-stride guard-page boundaries.
#undef _WIN32_WINNT
#include "check.h"
#include <stdint.h>
#include <stdio.h>
#include <string.h>

#define PAGE_STRIDE 0x4000u

#define HR_OK                       ((HRESULT)0x00000000L)
#define HR_NOINTERFACE              ((HRESULT)0x80004002L)
#define HR_UNEXPECTED               ((HRESULT)0x8000FFFFL)
#define HR_INVALIDARG               ((HRESULT)0x80070057L)
#define HR_DXGI_ERROR_UNSUPPORTED   ((HRESULT)0x887A0004L)

#define CREATION_ARGS_SIZE          ((SIZE_T)0x38u)
#define LAYERED_SIZE_ERROR          ((SIZE_T)-1)

#define LAYER_ID_OUTERMOST          0x00000000u
#define LAYER_ID_DXGI               0x00000040u
#define LAYER_ID_CORE               0xFFFFFFFFu

#define BUILTIN_IDX_OUTERMOST       0u
#define BUILTIN_IDX_DXGI            1u
#define BUILTIN_IDX_CORE            2u

#define OUTERMOST_LAYER_SIZE        ((SIZE_T)0x50u)
#define DXGI_LAYER_SIZE             ((SIZE_T)0x7b0u)
#define CORE_LAYER_SIZE             ((SIZE_T)0x1240u)


#define FL_10_1                     0xA100u
#define FL_11_0                     0xB000u
#define D3D11_FLAG_BGRA             0x00000020u

typedef struct LocalGuid {
    uint32_t Data1;
    uint16_t Data2;
    uint16_t Data3;
    uint8_t  Data4[8];
} LocalGuid;

static const LocalGuid kIID_IUnknown = {
    0x00000000u, 0x0000u, 0x0000u, { 0xC0, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x46 }
};
static const LocalGuid kIID_IDXGIFactory = {
    0x7b7166ecu, 0x21c7u, 0x44aeu, { 0xb2, 0x1a, 0xc9, 0xae, 0x32, 0x1a, 0xe3, 0x69 }
};
static const LocalGuid kIID_IDXGIDevice = {
    0x54ec77fau, 0x1377u, 0x44e6u, { 0x8c, 0x32, 0x88, 0xfd, 0x5f, 0x44, 0xc8, 0x4c }
};
static const LocalGuid kIID_ID3D11Device = {
    0xdb6f6ddbu, 0xac77u, 0x4e88u, { 0x82, 0x53, 0x81, 0x9d, 0xf9, 0xbb, 0xf1, 0x40 }
};
static const LocalGuid kIID_ID3D11Device1 = {
    0xa04bfb29u, 0x08efu, 0x43d6u, { 0xa4, 0x9c, 0xa9, 0xbd, 0xbd, 0xcb, 0xe6, 0x86 }
};
static const LocalGuid kIID_Bogus = {
    0x11111111u, 0x2222u, 0x3333u, { 0x44, 0x44, 0x55, 0x55, 0x55, 0x55, 0x55, 0x55 }
};

typedef struct LayeredDeviceCreationArgs {
    void       *layer_memory;      // +0x00
    SIZE_T      layer_memory_size; // +0x08
    const UINT *layer_ids;         // +0x10
    const UINT *layer_indices;     // +0x18
    void       *adapter;           // +0x20
    UINT        creation_flags;    // +0x28
    UINT        feature_level;     // +0x2C
    UINT        max_feature_level; // +0x30
    UINT        reserved;          // +0x34
} LayeredDeviceCreationArgs;


typedef struct UnknownVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const LocalGuid *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
} UnknownVtbl;
typedef struct { const UnknownVtbl *lpVtbl; } UnknownObj;

typedef struct DxgiFactoryVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const LocalGuid *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    void   *SetPrivateData;
    void   *SetPrivateDataInterface;
    void   *GetPrivateData;
    void   *GetParent;
    HRESULT (STDMETHODCALLTYPE *EnumAdapters)(void *, UINT, void **);
} DxgiFactoryVtbl;
typedef struct { const DxgiFactoryVtbl *lpVtbl; } DxgiFactoryObj;

typedef struct DxgiDeviceVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const LocalGuid *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    void   *SetPrivateData;
    void   *SetPrivateDataInterface;
    void   *GetPrivateData;
    void   *GetParent;
    HRESULT (STDMETHODCALLTYPE *GetAdapter)(void *, void **);
} DxgiDeviceVtbl;
typedef struct { const DxgiDeviceVtbl *lpVtbl; } DxgiDeviceObj;

typedef struct D3d11DeviceVtbl {
    HRESULT (STDMETHODCALLTYPE *QueryInterface)(void *, const LocalGuid *, void **);
    ULONG   (STDMETHODCALLTYPE *AddRef)(void *);
    ULONG   (STDMETHODCALLTYPE *Release)(void *);
    void   *slots_3_to_36[34];
    UINT    (STDMETHODCALLTYPE *GetFeatureLevel)(void *);       // slot 37
    UINT    (STDMETHODCALLTYPE *GetCreationFlags)(void *);      // slot 38
    HRESULT (STDMETHODCALLTYPE *GetDeviceRemovedReason)(void *);// slot 39
    void    (STDMETHODCALLTYPE *GetImmediateContext)(void *, void **); // slot 40
} D3d11DeviceVtbl;
typedef struct { const D3d11DeviceVtbl *lpVtbl; } D3d11DeviceObj;

typedef SIZE_T  (WINAPI *PfnD3D11CoreGetLayeredDeviceSize)(const void *, SIZE_T);
typedef HRESULT (WINAPI *PfnD3D11CoreCreateLayeredDevice)(const void *, SIZE_T, void *, const LocalGuid *, void **);
typedef HRESULT (WINAPI *PfnCreateDXGIFactory)(const LocalGuid *, void **);

static PfnD3D11CoreGetLayeredDeviceSize g_get_size = NULL;
static PfnD3D11CoreCreateLayeredDevice  g_create_layered = NULL;

int main(void) {
    CHECK(sizeof(LayeredDeviceCreationArgs) == CREATION_ARGS_SIZE);

    HMODULE d3d11 = LoadLibraryA("d3d11.dll");
    HMODULE dxgi = LoadLibraryA("dxgi.dll");
    CHECK(d3d11 != NULL && dxgi != NULL);

    g_get_size = (PfnD3D11CoreGetLayeredDeviceSize)(void *)GetProcAddress(
        d3d11, "D3D11CoreGetLayeredDeviceSize");
    g_create_layered = (PfnD3D11CoreCreateLayeredDevice)(void *)GetProcAddress(
        d3d11, "D3D11CoreCreateLayeredDevice");
    PfnCreateDXGIFactory create_factory =
        (PfnCreateDXGIFactory)(void *)GetProcAddress(dxgi, "CreateDXGIFactory");
    CHECK(g_get_size && g_create_layered && create_factory);

    // 1. Basic validation and built-in layer sizing.
    const UINT builtin_ids[3] = { LAYER_ID_OUTERMOST, LAYER_ID_DXGI, LAYER_ID_CORE };
    const UINT builtin_idx[3] = { BUILTIN_IDX_OUTERMOST, BUILTIN_IDX_DXGI, BUILTIN_IDX_CORE };
    LayeredDeviceCreationArgs base;
    memset(&base, 0, sizeof(base));
    base.layer_ids = builtin_ids;
    base.layer_indices = builtin_idx;
    base.creation_flags = D3D11_FLAG_BGRA;
    base.feature_level = FL_10_1;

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

    // Unaligned +1 56-byte args buffer.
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

    // 2. D3D11CoreCreateLayeredDevice argument validation.
    CHECK(g_create_layered(&base, CREATION_ARGS_SIZE, NULL, &kIID_ID3D11Device, NULL) ==
          HR_UNEXPECTED);

    BYTE unaligned_out[sizeof(void *) + 2];
    memset(unaligned_out, 0xCC, sizeof(unaligned_out));
    void *sentinel = (void *)(uintptr_t)0x12345678u;
    memcpy(unaligned_out + 1, &sentinel, sizeof(sentinel));
    CHECK(g_create_layered(NULL, CREATION_ARGS_SIZE, NULL, &kIID_ID3D11Device,
                           (void **)(unaligned_out + 1)) == HR_INVALIDARG);
    void *out_val = sentinel;
    memcpy(&out_val, unaligned_out + 1, sizeof(out_val));
    CHECK(out_val == NULL);
    CHECK(unaligned_out[0] == 0xCC && unaligned_out[sizeof(void *) + 1] == 0xCC);

    void *dev_ptr = sentinel;
    CHECK(g_create_layered(&base, CREATION_ARGS_SIZE - 4u, NULL, &kIID_ID3D11Device, &dev_ptr) ==
          HR_INVALIDARG && dev_ptr == NULL);
    CHECK(g_create_layered(&base, CREATION_ARGS_SIZE, NULL, NULL, &dev_ptr) ==
          HR_INVALIDARG && dev_ptr == NULL);
    CHECK(g_create_layered(&bad, CREATION_ARGS_SIZE, NULL, &kIID_ID3D11Device, &dev_ptr) ==
          HR_INVALIDARG && dev_ptr == NULL);

    // Outermost rejects non-null pOuterUnk or pre-populated layer_memory.
    uint64_t dummy_outer = 0;
    CHECK(g_create_layered(&base, CREATION_ARGS_SIZE, &dummy_outer, &kIID_ID3D11Device, &dev_ptr) ==
          HR_INVALIDARG && dev_ptr == NULL);
    LayeredDeviceCreationArgs bad_outer = base;
    bad_outer.layer_memory = &dummy_outer;
    CHECK(g_create_layered(&bad_outer, CREATION_ARGS_SIZE, NULL, &kIID_ID3D11Device, &dev_ptr) ==
          HR_INVALIDARG && dev_ptr == NULL);

    // Inner built-in layers (0x40, 0xFFFFFFFF) reject NULL memory / NULL pOuterUnk with E_UNEXPECTED.
    CHECK(g_create_layered(&dxgi_only, CREATION_ARGS_SIZE, NULL, &kIID_ID3D11Device, &dev_ptr) ==
          HR_UNEXPECTED && dev_ptr == NULL);
    CHECK(g_create_layered(&core_only, CREATION_ARGS_SIZE, NULL, &kIID_ID3D11Device, &dev_ptr) ==
          HR_UNEXPECTED && dev_ptr == NULL);

    // Unsupported feature level and fake adapter pointer rejected honestly.
    LayeredDeviceCreationArgs bad_fl = base;
    bad_fl.feature_level = 0xDEADBEEFu;
    CHECK(g_create_layered(&bad_fl, CREATION_ARGS_SIZE, NULL, &kIID_ID3D11Device, &dev_ptr) ==
          HR_INVALIDARG && dev_ptr == NULL);

    uint64_t fake_adapter[8];
    memset(fake_adapter, 0, sizeof(fake_adapter));
    LayeredDeviceCreationArgs bad_adapter = base;
    bad_adapter.adapter = fake_adapter;
    CHECK(g_create_layered(&bad_adapter, CREATION_ARGS_SIZE, NULL, &kIID_ID3D11Device, &dev_ptr) ==
          HR_NOINTERFACE && dev_ptr == NULL);

    // 3. Guard-page boundary checks with 0x4000 stride.
    BYTE *region = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(region != NULL);
    BYTE *guard = region + PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    // Args straddling guard page by 1 byte -> rejected without fault.
    BYTE *straddle_args = guard - (CREATION_ARGS_SIZE - 1u);
    CHECK(g_get_size(straddle_args, CREATION_ARGS_SIZE) == LAYERED_SIZE_ERROR);
    CHECK(g_create_layered(straddle_args, CREATION_ARGS_SIZE, NULL, &kIID_ID3D11Device, &dev_ptr) ==
          HR_INVALIDARG && dev_ptr == NULL);

    // Args placed cleanly at exact end of readable page -> succeeds.
    BYTE *edge_args = guard - CREATION_ARGS_SIZE;
    memcpy(edge_args, &base, sizeof(base));
    CHECK(g_get_size(edge_args, CREATION_ARGS_SIZE) ==
          (OUTERMOST_LAYER_SIZE + DXGI_LAYER_SIZE + CORE_LAYER_SIZE));

    // pLayerIds / pLayerIndices straddling guard -> rejected without fault.
    LayeredDeviceCreationArgs edge_ids_bad = base;
    edge_ids_bad.layer_ids = (const UINT *)(guard - 3u);
    CHECK(g_get_size(&edge_ids_bad, CREATION_ARGS_SIZE) == LAYERED_SIZE_ERROR);
    CHECK(g_create_layered(&edge_ids_bad, CREATION_ARGS_SIZE, NULL, &kIID_ID3D11Device, &dev_ptr) ==
          HR_INVALIDARG);

    LayeredDeviceCreationArgs edge_idx_bad = base;
    edge_idx_bad.layer_indices = (const UINT *)(guard - 3u);
    CHECK(g_get_size(&edge_idx_bad, CREATION_ARGS_SIZE) == LAYERED_SIZE_ERROR);
    CHECK(g_create_layered(&edge_idx_bad, CREATION_ARGS_SIZE, NULL, &kIID_ID3D11Device, &dev_ptr) ==
          HR_INVALIDARG);

    // Leaf 0xFFFFFFFF with 4-byte pLayerIds/pLayerIndices right at guard - 4 succeeds without reading guard.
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
    CHECK(g_create_layered(&base, CREATION_ARGS_SIZE, NULL, &kIID_ID3D11Device,
                           (void **)(guard - (sizeof(void *) - 1u))) == HR_UNEXPECTED);

    // 4. Genuine Metal-backed D3D11 device creation through built-in layers [0x0, 0x40, 0xFFFFFFFF].
    DxgiFactoryObj *factory = NULL;
    CHECK(create_factory(&kIID_IDXGIFactory, (void **)&factory) == HR_OK && factory != NULL);
    UnknownObj *adapter = NULL;
    HRESULT enum_hr = factory->lpVtbl->EnumAdapters(factory, 0u, (void **)&adapter);
    if (enum_hr == HR_OK && adapter != NULL) {
        LayeredDeviceCreationArgs with_adapter = base;
        with_adapter.adapter = adapter;

        // Unknown IID -> E_NOINTERFACE (or DXGI_ERROR_UNSUPPORTED on headless host).
        dev_ptr = sentinel;
        HRESULT qi_hr = g_create_layered(
            &with_adapter, CREATION_ARGS_SIZE, NULL, &kIID_Bogus, &dev_ptr);
        CHECK((qi_hr == HR_NOINTERFACE || qi_hr == HR_DXGI_ERROR_UNSUPPORTED) && dev_ptr == NULL);

        // Create genuine ID3D11Device via unaligned args and output buffer.
        memcpy(unaligned_args + 1, &with_adapter, sizeof(with_adapter));
        HRESULT dev_hr = g_create_layered(
            unaligned_args + 1,
            CREATION_ARGS_SIZE,
            NULL,
            &kIID_ID3D11Device,
            (void **)(unaligned_out + 1));
        CHECK(dev_hr == HR_OK || dev_hr == HR_DXGI_ERROR_UNSUPPORTED);
        if (dev_hr == HR_OK) {
            D3d11DeviceObj *dev = NULL;
            memcpy(&dev, unaligned_out + 1, sizeof(dev));
            CHECK(dev != NULL);
            CHECK(dev->lpVtbl->GetFeatureLevel(dev) == FL_10_1);
            CHECK(dev->lpVtbl->GetCreationFlags(dev) == D3D11_FLAG_BGRA);
            CHECK(dev->lpVtbl->GetDeviceRemovedReason(dev) == HR_OK);

            UnknownObj *imm = NULL;
            dev->lpVtbl->GetImmediateContext(dev, (void **)&imm);
            CHECK(imm != NULL);
            imm->lpVtbl->Release(imm);

            DxgiDeviceObj *dxgi_dev = NULL;
            CHECK(dev->lpVtbl->QueryInterface(dev, &kIID_IDXGIDevice, (void **)&dxgi_dev) == HR_OK &&
                  dxgi_dev != NULL);
            UnknownObj *got_adapter = NULL;
            CHECK(dxgi_dev->lpVtbl->GetAdapter(dxgi_dev, (void **)&got_adapter) == HR_OK &&
                  got_adapter == adapter);
            got_adapter->lpVtbl->Release(got_adapter);
            dxgi_dev->lpVtbl->Release(dxgi_dev);

            UnknownObj *dev1 = NULL;
            CHECK(dev->lpVtbl->QueryInterface(dev, &kIID_ID3D11Device1, (void **)&dev1) == HR_OK &&
                  dev1 != NULL);
            dev1->lpVtbl->Release(dev1);

            UnknownObj *unk = NULL;
            CHECK(dev->lpVtbl->QueryInterface(dev, &kIID_IUnknown, (void **)&unk) == HR_OK &&
                  unk != NULL);
            unk->lpVtbl->Release(unk);

            CHECK(dev->lpVtbl->Release(dev) == 0u);
        }
        adapter->lpVtbl->Release(adapter);
    }
    factory->lpVtbl->Release(factory);

    CHECK(VirtualFree(region, 0, MEM_RELEASE));
    puts("PASS zero_layer102");
    return 0;
}
