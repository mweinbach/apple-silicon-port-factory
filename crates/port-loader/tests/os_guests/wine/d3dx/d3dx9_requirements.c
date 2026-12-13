// CPU-only D3DX9 negotiation and 8-, 9-, 10-slot Win64 COM dispatch.
// No D3D device, window, or rendering backend is initialized.
#undef _WIN32_WINNT
#include "check.h"
#include <d3d9.h>

#define BIND(sym, ...)                                                     \
    HRESULT(WINAPI *sym)(__VA_ARGS__) = (void *)GetProcAddress(lib, #sym); \
    CHECK(sym)
#define REJECT_IF(e)             \
    do {                         \
        if (e) {                 \
            line = __LINE__;     \
            return E_UNEXPECTED; \
        }                        \
    } while (0)
#define DEF (~0u)

static IDirect3D9 parent;
static IDirect3DDevice9 device;
static IDirect3DTexture9 texture;
static IDirect3DVolumeTexture9 volume;
static IDirect3DCubeTexture9 cube;
static unsigned refs, released, checks, created, line;
static D3DRESOURCETYPE kind;
static DWORD usage, caps_extra;
static BOOL reject_all, fail_caps, fail_display, fail_create;

static ULONG WINAPI release(IDirect3D9 *self) {
    REJECT_IF(self != &parent || refs != 1);
    ++released;
    return --refs;
}
static HRESULT WINAPI get_parent(IDirect3DDevice9 *self, IDirect3D9 **out) {
    REJECT_IF(self != &device || !out || refs);
    *out = &parent;
    ++refs;
    return S_OK;
}
static HRESULT WINAPI get_caps(IDirect3DDevice9 *self, D3DCAPS9 *out) {
    REJECT_IF(self != &device || !out);
    if (fail_caps)
        return E_FAIL;
    *out = (D3DCAPS9){.DevCaps2 = D3DDEVCAPS2_STREAMOFFSET,
                      .MaxStreams = 16,
                      .TextureCaps = D3DPTEXTURECAPS_CUBEMAP | D3DPTEXTURECAPS_VOLUMEMAP |
                                     D3DPTEXTURECAPS_MIPCUBEMAP | D3DPTEXTURECAPS_MIPVOLUMEMAP | caps_extra,
                      .MaxTextureWidth = 4096,
                      .MaxTextureHeight = 2048,
                      .MaxVolumeExtent = 512};
    return S_OK;
}
static HRESULT WINAPI get_params(IDirect3DDevice9 *self, D3DDEVICE_CREATION_PARAMETERS *out) {
    REJECT_IF(self != &device || !out || refs != 1);
    *out = (D3DDEVICE_CREATION_PARAMETERS){.AdapterOrdinal = 7, .DeviceType = D3DDEVTYPE_REF};
    return S_OK;
}
static HRESULT WINAPI get_mode(IDirect3DDevice9 *self, UINT swap_chain, D3DDISPLAYMODE *out) {
    REJECT_IF(self != &device || !out || swap_chain || refs != 1);
    if (fail_display)
        return E_FAIL;
    *out = (D3DDISPLAYMODE){.Width = 1920, .Height = 1080, .Format = D3DFMT_X8R8G8B8};
    return S_OK;
}
static HRESULT WINAPI check_format(IDirect3D9 *self, UINT adapter, D3DDEVTYPE type, D3DFORMAT display,
                                   DWORD flags, D3DRESOURCETYPE rtype, D3DFORMAT fmt) {
    REJECT_IF(self != &parent || adapter != 7 || type != D3DDEVTYPE_REF || display != D3DFMT_X8R8G8B8 ||
              refs != 1 || rtype != kind || flags != usage);
    ++checks;
    return !reject_all && (fmt == D3DFMT_DXT1 || fmt == D3DFMT_A8R8G8B8 || fmt == D3DFMT_X8R8G8B8)
               ? S_OK
               : D3DERR_NOTAVAILABLE;
}
static HRESULT WINAPI create_texture(IDirect3DDevice9 *self, UINT w, UINT h, UINT mips, DWORD flags,
                                     D3DFORMAT fmt, D3DPOOL pool, IDirect3DTexture9 **out, HANDLE *shared) {
    REJECT_IF(self != &device || refs || !out || shared != NULL || w != 4 || h != 12 || mips != 4 ||
              flags != D3DUSAGE_RENDERTARGET || fmt != D3DFMT_DXT1 || pool != D3DPOOL_SYSTEMMEM);
    ++created;
    *out = &texture;
    return S_OK;
}
static HRESULT WINAPI create_volume(IDirect3DDevice9 *self, UINT w, UINT h, UINT d, UINT mips, DWORD flags,
                                    D3DFORMAT fmt, D3DPOOL pool, IDirect3DVolumeTexture9 **out,
                                    HANDLE *shared) {
    REJECT_IF(self != &device || refs || !out || shared != NULL || w != 17 || h != 17 || d != 55 ||
              mips != 6 || flags || fmt != D3DFMT_X8R8G8B8 || pool != D3DPOOL_SCRATCH);
    ++created;
    if (fail_create)
        return E_FAIL;
    *out = &volume;
    return S_OK;
}
static HRESULT WINAPI create_cube(IDirect3DDevice9 *self, UINT size, UINT mips, DWORD flags, D3DFORMAT fmt,
                                  D3DPOOL pool, IDirect3DCubeTexture9 **out, HANDLE *shared) {
    REJECT_IF(self != &device || refs || !out || shared != NULL || size != 63 || mips ||
              flags != D3DUSAGE_AUTOGENMIPMAP || fmt != D3DFMT_A8R8G8B8 || pool != D3DPOOL_MANAGED);
    ++created;
    *out = &cube;
    return S_OK;
}

int main(void) {
    HMODULE lib = LoadLibraryW(L"d3dx9_43.dll");
    CHECK(lib);
    UINT(WINAPI * D3DXGetDriverLevel)(IDirect3DDevice9 *) = (void *)GetProcAddress(lib, "D3DXGetDriverLevel");
    CHECK(D3DXGetDriverLevel);
    BIND(D3DXCheckTextureRequirements, IDirect3DDevice9 *, UINT *, UINT *, UINT *, DWORD, D3DFORMAT *,
         D3DPOOL);
    BIND(D3DXCheckCubeTextureRequirements, IDirect3DDevice9 *, UINT *, UINT *, DWORD, D3DFORMAT *, D3DPOOL);
    BIND(D3DXCheckVolumeTextureRequirements, IDirect3DDevice9 *, UINT *, UINT *, UINT *, UINT *, DWORD,
         D3DFORMAT *, D3DPOOL);
    BIND(D3DXCreateTexture, IDirect3DDevice9 *, UINT, UINT, UINT, DWORD, D3DFORMAT, D3DPOOL,
         IDirect3DTexture9 **);
    BIND(D3DXCreateCubeTexture, IDirect3DDevice9 *, UINT, UINT, DWORD, D3DFORMAT, D3DPOOL,
         IDirect3DCubeTexture9 **);
    BIND(D3DXCreateVolumeTexture, IDirect3DDevice9 *, UINT, UINT, UINT, UINT, DWORD, D3DFORMAT, D3DPOOL,
         IDirect3DVolumeTexture9 **);
    IDirect3D9Vtbl pvt = {.Release = release, .CheckDeviceFormat = check_format};
    IDirect3DDevice9Vtbl dvt = {.GetDirect3D = get_parent,
                                .GetDeviceCaps = get_caps,
                                .GetCreationParameters = get_params,
                                .GetDisplayMode = get_mode,
                                .CreateTexture = create_texture,
                                .CreateCubeTexture = create_cube,
                                .CreateVolumeTexture = create_volume};
    parent.lpVtbl = &pvt;
    device.lpVtbl = &dvt;
    CHECK(D3DXGetDriverLevel(&device) == 900 && !line);
    CHECK(D3DXGetDriverLevel(NULL) == 0);
    UINT w = DEF, h = 63, d = 0, mips = 0;
    D3DFORMAT fmt = D3DFMT_UNKNOWN;
    kind = D3DRTYPE_TEXTURE;
    CHECK(D3DXCheckTextureRequirements(&device, &w, &h, &mips, DEF, &fmt, D3DPOOL_DEFAULT) == S_OK);
    CHECK(!line && !refs && w == 63 && h == 63 && mips == 6 && fmt == D3DFMT_A8R8G8B8 && released == 1);
    fmt = D3DFMT_DXT5;
    w = h = 2;
    mips = 1;
    CHECK(D3DXCheckTextureRequirements(&device, &w, &h, &mips, 0, &fmt, D3DPOOL_DEFAULT) == S_OK);
    CHECK(!line && !refs && w == 2 && h == 2 && mips == 1 && fmt == D3DFMT_A8R8G8B8 && checks > 3);
    kind = D3DRTYPE_CUBETEXTURE;
    caps_extra = D3DPTEXTURECAPS_CUBEMAP_POW2;
    w = 63;
    mips = 99;
    CHECK(D3DXCheckCubeTextureRequirements(&device, &w, &mips, 0, NULL, D3DPOOL_DEFAULT) == S_OK);
    CHECK(!line && !refs && w == 64 && mips == 7);
    kind = D3DRTYPE_VOLUMETEXTURE;
    caps_extra = D3DPTEXTURECAPS_VOLUMEMAP_POW2;
    w = 284;
    h = 137;
    d = 55;
    mips = 20;
    CHECK(D3DXCheckVolumeTextureRequirements(&device, &w, &h, &d, &mips, 0, NULL, D3DPOOL_DEFAULT) == S_OK);
    CHECK(!line && !refs && w == 512 && h == 256 && d == 64 && mips == 10 && released == 4);
    caps_extra = 0;
    kind = D3DRTYPE_TEXTURE;
    w = DEF;
    mips = 77;
    CHECK(D3DXCheckTextureRequirements(&device, &w, NULL, &mips, D3DUSAGE_WRITEONLY, NULL, D3DPOOL_DEFAULT) ==
          D3DERR_INVALIDCALL);
    CHECK(!refs && released == 4);
    reject_all = TRUE;
    CHECK(D3DXCheckTextureRequirements(&device, &w, NULL, &mips, 0, NULL, D3DPOOL_DEFAULT) ==
          D3DERR_NOTAVAILABLE);
    reject_all = FALSE;
    fail_display = TRUE;
    CHECK(D3DXCheckTextureRequirements(&device, &w, NULL, &mips, 0, NULL, D3DPOOL_DEFAULT) == E_FAIL);
    fail_display = FALSE;
    fail_caps = TRUE;
    CHECK(D3DXCheckTextureRequirements(&device, &w, NULL, &mips, 0, NULL, D3DPOOL_DEFAULT) ==
          D3DERR_INVALIDCALL);
    CHECK(!line && !refs && released == 7 && w == DEF && mips == 77);
    fail_caps = FALSE;
    IDirect3DTexture9 *tex = NULL;
    IDirect3DVolumeTexture9 *vol = NULL;
    IDirect3DCubeTexture9 *cub = NULL;
    usage = D3DUSAGE_RENDERTARGET;
    CHECK(D3DXCreateTexture(&device, 2, 9, 0, usage, D3DFMT_DXT1, D3DPOOL_SYSTEMMEM, &tex) == S_OK);
    CHECK(!line && tex == &texture && created == 1);
    kind = D3DRTYPE_VOLUMETEXTURE;
    usage = 0;
    CHECK(D3DXCreateVolumeTexture(&device, DEF, 17, 55, 99, usage, D3DFMT_R8G8B8, D3DPOOL_SCRATCH, &vol) ==
          S_OK);
    CHECK(!line && vol == &volume && created == 2);
    fail_create = TRUE;
    CHECK(D3DXCreateVolumeTexture(&device, DEF, 17, 55, 99, usage, D3DFMT_R8G8B8, D3DPOOL_SCRATCH, &vol) ==
          E_FAIL);
    CHECK(!line && vol == &volume && created == 3);
    kind = D3DRTYPE_CUBETEXTURE;
    usage = D3DUSAGE_AUTOGENMIPMAP;
    CHECK(D3DXCreateCubeTexture(&device, 63, 3, usage, D3DFMT_UNKNOWN, D3DPOOL_MANAGED, &cub) == S_OK);
    CHECK(!line && cub == &cube && created == 4 && !refs && released == 11);
    CHECK(FreeLibrary(lib));
    puts("PASS d3dx9_requirements");
    return 0;
}
