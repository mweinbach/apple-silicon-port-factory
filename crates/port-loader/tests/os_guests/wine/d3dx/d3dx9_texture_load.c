// CPU-only texture factory checks. The Win64 guest supplies the complete
// device, parent, three texture kinds and lockable surface/volume levels.
// Dirty DWORD high halves exercise 14-, 15- and 16-slot calls.
#undef _WIN32_WINNT
#include "check.h"
#include <d3dx9.h>
#include <stddef.h>
_Static_assert(sizeof(D3DXIMAGE_INFO) == 28, "D3DXIMAGE_INFO layout");
_Static_assert(offsetof(IDirect3DDevice9Vtbl, CreateTexture) == 23 * 8, "CreateTexture slot");
_Static_assert(offsetof(IDirect3DDevice9Vtbl, CreateVolumeTexture) == 24 * 8, "CreateVolumeTexture slot");
_Static_assert(offsetof(IDirect3DDevice9Vtbl, CreateCubeTexture) == 25 * 8, "CreateCubeTexture slot");

#define REJECT(expr)             \
    do {                         \
        if (expr) {              \
            bad = __LINE__;      \
            return E_UNEXPECTED; \
        }                        \
    } while (0)
#define WIDE(value) (UINT64_C(0xd3d9f00d00000000) | (UINT)(value))
#define GUARD UINT64_C(0x87654321abcdef01)
typedef HRESULT(WINAPI *load2d_t)(IDirect3DDevice9 *, const void *, UINT, UINT, UINT, UINT, DWORD, D3DFORMAT,
                                  UINT64, UINT64, UINT64, UINT64, D3DXIMAGE_INFO *, PALETTEENTRY *,
                                  IDirect3DTexture9 **);
typedef HRESULT(WINAPI *loadcube_t)(IDirect3DDevice9 *, const void *, UINT, UINT, UINT, DWORD, D3DFORMAT,
                                    D3DPOOL, UINT64, UINT64, UINT64, D3DXIMAGE_INFO *, PALETTEENTRY *,
                                    IDirect3DCubeTexture9 **);
typedef HRESULT(WINAPI *loadvol_t)(IDirect3DDevice9 *, const void *, UINT, UINT, UINT, UINT, UINT, DWORD,
                                   UINT64, UINT64, UINT64, UINT64, UINT64, D3DXIMAGE_INFO *, PALETTEENTRY *,
                                   IDirect3DVolumeTexture9 **);

static IDirect3D9 parent;
static IDirect3DDevice9 device;
static IDirect3DTexture9 tex;
static IDirect3DCubeTexture9 cube;
static IDirect3DVolumeTexture9 vol;
static D3DRESOURCETYPE kind;
static UINT bad, parent_refs, creates, releases, held;
struct layer {
    union {
        IDirect3DSurface9 surf;
        IDirect3DVolume9 volume;
    };
    UINT extent, refs, locks, unlocks;
    BOOL fail;
    BYTE data[80];
};
static struct layer levels[12];

static ULONG WINAPI release_parent(IDirect3D9 *self) {
    REJECT(self != &parent || parent_refs != 1);
    return --parent_refs;
}
static HRESULT WINAPI check_format(IDirect3D9 *self, UINT adapter, D3DDEVTYPE type, D3DFORMAT display,
                                   DWORD usage, D3DRESOURCETYPE what, D3DFORMAT fmt) {
    REJECT(self != &parent || parent_refs != 1 || adapter != 7 || type != D3DDEVTYPE_REF ||
           display != D3DFMT_X8R8G8B8 || usage || what != kind || fmt != D3DFMT_A8R8G8B8);
    return S_OK;
}
static HRESULT WINAPI get_parent(IDirect3DDevice9 *self, IDirect3D9 **out) {
    REJECT(self != &device || !out || parent_refs);
    *out = &parent;
    ++parent_refs;
    return S_OK;
}
static HRESULT WINAPI get_caps(IDirect3DDevice9 *self, D3DCAPS9 *out) {
    REJECT(self != &device || !out);
    *out = (D3DCAPS9){.MaxTextureWidth = 16,
                      .MaxTextureHeight = 16,
                      .MaxVolumeExtent = 16,
                      .TextureCaps = D3DPTEXTURECAPS_CUBEMAP | D3DPTEXTURECAPS_VOLUMEMAP |
                                     D3DPTEXTURECAPS_MIPCUBEMAP | D3DPTEXTURECAPS_MIPVOLUMEMAP};
    return S_OK;
}
static HRESULT WINAPI get_params(IDirect3DDevice9 *self, D3DDEVICE_CREATION_PARAMETERS *out) {
    REJECT(self != &device || !out || !parent_refs);
    *out = (D3DDEVICE_CREATION_PARAMETERS){.AdapterOrdinal = 7, .DeviceType = D3DDEVTYPE_REF};
    return S_OK;
}
static HRESULT WINAPI get_mode(IDirect3DDevice9 *self, UINT swap, D3DDISPLAYMODE *out) {
    REJECT(self != &device || !out || swap || !parent_refs);
    *out = (D3DDISPLAYMODE){.Width = 640, .Height = 480, .Format = D3DFMT_X8R8G8B8};
    return S_OK;
}

static HRESULT describe_surface(struct layer *p, D3DSURFACE_DESC *out) {
    REJECT(!out);
    *out = (D3DSURFACE_DESC){.Width = p->extent,
                             .Height = p->extent,
                             .Format = D3DFMT_A8R8G8B8,
                             .Type = D3DRTYPE_SURFACE,
                             .Pool = D3DPOOL_MANAGED};
    return S_OK;
}
static HRESULT describe_volume(struct layer *p, D3DVOLUME_DESC *out) {
    REJECT(!out);
    *out = (D3DVOLUME_DESC){.Width = p->extent,
                            .Height = p->extent,
                            .Depth = p->extent,
                            .Format = D3DFMT_A8R8G8B8,
                            .Type = D3DRTYPE_VOLUME,
                            .Pool = D3DPOOL_MANAGED};
    return S_OK;
}
static HRESULT WINAPI surf_desc(IDirect3DSurface9 *self, D3DSURFACE_DESC *out) {
    return describe_surface((struct layer *)self, out);
}
static HRESULT WINAPI vol_desc(IDirect3DVolume9 *self, D3DVOLUME_DESC *out) {
    return describe_volume((struct layer *)self, out);
}
static HRESULT WINAPI surf_lock(IDirect3DSurface9 *self, D3DLOCKED_RECT *out, const RECT *rect, DWORD flags) {
    struct layer *p = (struct layer *)self;
    REJECT(!out || rect || (flags && flags != D3DLOCK_READONLY) || p->refs != 1 || p->locks != p->unlocks);
    *out = (D3DLOCKED_RECT){.Pitch = 12, .pBits = p->data + 1};
    ++p->locks;
    return S_OK;
}
static HRESULT WINAPI vol_lock(IDirect3DVolume9 *self, D3DLOCKED_BOX *out, const D3DBOX *box, DWORD flags) {
    struct layer *p = (struct layer *)self;
    REJECT(!out || box || (flags && flags != D3DLOCK_READONLY) || p->refs != 1 || p->locks != p->unlocks);
    *out = (D3DLOCKED_BOX){.RowPitch = 12, .SlicePitch = 32, .pBits = p->data + 1};
    ++p->locks;
    return S_OK;
}
#define LAYER_METHODS(prefix, Type)                         \
    static ULONG WINAPI prefix##_release(Type *self) {      \
        struct layer *p = (struct layer *)self;             \
        REJECT(p->refs != 1 || p->locks != p->unlocks);     \
        return --p->refs;                                   \
    }                                                       \
    static HRESULT WINAPI prefix##_unlock(Type *self) {     \
        struct layer *p = (struct layer *)self;             \
        REJECT(p->refs != 1 || p->locks != p->unlocks + 1); \
        ++p->unlocks;                                       \
        return p->fail ? E_FAIL : S_OK;                     \
    }
LAYER_METHODS(surf, IDirect3DSurface9)
LAYER_METHODS(vol, IDirect3DVolume9)
static IDirect3DSurface9Vtbl svt = {
    .GetDesc = surf_desc, .Release = surf_release, .LockRect = surf_lock, .UnlockRect = surf_unlock};
static IDirect3DVolume9Vtbl vvt = {
    .GetDesc = vol_desc, .Release = vol_release, .LockBox = vol_lock, .UnlockBox = vol_unlock};

#define TEXTURE_METHODS(prefix, Type, rtype, desc, fn)                        \
    static ULONG WINAPI prefix##_release(Type *self) {                        \
        REJECT(self != &prefix || held != 1);                                 \
        ++releases;                                                           \
        return --held;                                                        \
    }                                                                         \
    static DWORD WINAPI prefix##_count(Type *self) {                          \
        REJECT(self != &prefix || !held);                                     \
        return 2;                                                             \
    }                                                                         \
    static D3DRESOURCETYPE WINAPI prefix##_type(Type *self) {                 \
        REJECT(self != &prefix || !held);                                     \
        return rtype;                                                         \
    }                                                                         \
    static HRESULT WINAPI prefix##_level(Type *self, UINT index, desc *out) { \
        REJECT(self != &prefix || !held || index >= 2);                       \
        return fn(&levels[index], out);                                       \
    }
TEXTURE_METHODS(tex, IDirect3DTexture9, D3DRTYPE_TEXTURE, D3DSURFACE_DESC, describe_surface)
TEXTURE_METHODS(cube, IDirect3DCubeTexture9, D3DRTYPE_CUBETEXTURE, D3DSURFACE_DESC, describe_surface)
static ULONG WINAPI volume_release(IDirect3DVolumeTexture9 *self) {
    REJECT(self != &vol || held != 1);
    ++releases;
    return --held;
}
static DWORD WINAPI volume_count(IDirect3DVolumeTexture9 *self) {
    REJECT(self != &vol || !held);
    return 2;
}
static D3DRESOURCETYPE WINAPI volume_type(IDirect3DVolumeTexture9 *self) {
    REJECT(self != &vol || !held);
    return D3DRTYPE_VOLUMETEXTURE;
}
static HRESULT WINAPI volume_level(IDirect3DVolumeTexture9 *self, UINT index, D3DVOLUME_DESC *out) {
    REJECT(self != &vol || !held || index >= 2);
    return describe_volume(&levels[index], out);
}
static HRESULT WINAPI get_surface(IDirect3DTexture9 *self, UINT index, IDirect3DSurface9 **out) {
    REJECT(self != &tex || !held || !out || index >= 2 || levels[index].refs);
    *out = &levels[index].surf;
    ++levels[index].refs;
    return S_OK;
}
static HRESULT WINAPI get_face(IDirect3DCubeTexture9 *self, D3DCUBEMAP_FACES face, UINT index,
                               IDirect3DSurface9 **out) {
    REJECT(self != &cube || !held || !out || (UINT)face >= 6 || index >= 2);
    struct layer *p = &levels[(UINT)face * 2 + index];
    REJECT(p->refs);
    *out = &p->surf;
    ++p->refs;
    return S_OK;
}
static HRESULT WINAPI get_volume(IDirect3DVolumeTexture9 *self, UINT index, IDirect3DVolume9 **out) {
    REJECT(self != &vol || !held || !out || index >= 2 || levels[index].refs);
    *out = &levels[index].volume;
    ++levels[index].refs;
    return S_OK;
}
#define ALLOCATE(expected, instance)                                                                    \
    do {                                                                                                \
        REJECT(self != &device || kind != expected || parent_refs || held || !out || shared || flags || \
               n != 2 || fmt != D3DFMT_A8R8G8B8 || pool != D3DPOOL_MANAGED);                            \
        *out = &instance;                                                                               \
        ++creates;                                                                                      \
        ++held;                                                                                         \
        return S_OK;                                                                                    \
    } while (0)
static HRESULT WINAPI create_2d(IDirect3DDevice9 *self, UINT w, UINT h, UINT n, DWORD flags, D3DFORMAT fmt,
                                D3DPOOL pool, IDirect3DTexture9 **out, HANDLE *shared) {
    REJECT(w != 2 || h != 2);
    ALLOCATE(D3DRTYPE_TEXTURE, tex);
}
static HRESULT WINAPI create_cube(IDirect3DDevice9 *self, UINT w, UINT n, DWORD flags, D3DFORMAT fmt,
                                  D3DPOOL pool, IDirect3DCubeTexture9 **out, HANDLE *shared) {
    REJECT(w != 2);
    ALLOCATE(D3DRTYPE_CUBETEXTURE, cube);
}
static HRESULT WINAPI create_volume(IDirect3DDevice9 *self, UINT w, UINT h, UINT depth, UINT n, DWORD flags,
                                    D3DFORMAT fmt, D3DPOOL pool, IDirect3DVolumeTexture9 **out,
                                    HANDLE *shared) {
    REJECT(w != 2 || h != 2 || depth != 2);
    ALLOCATE(D3DRTYPE_VOLUMETEXTURE, vol);
}
static BOOL balanced(void) {
    if (bad || held || parent_refs || creates != releases)
        return FALSE;
    for (UINT i = 0; i < 12; ++i)
        if (levels[i].refs || levels[i].locks != levels[i].unlocks)
            return FALSE;
    return TRUE;
}
static UINT make_dds(BYTE *p, D3DRESOURCETYPE which, UINT nmips) {
    kind = which;
    UINT depth = kind == D3DRTYPE_VOLUMETEXTURE ? 2 : 1;
    UINT faces = kind == D3DRTYPE_CUBETEXTURE ? 6 : 1;
    memset(levels, 0, sizeof(levels));
    for (UINT i = 0; i < 12; ++i) {
        if (depth == 2)
            levels[i].volume.lpVtbl = &vvt;
        else
            levels[i].surf.lpVtbl = &svt;
        levels[i].extent = (i & 1) ? 1 : 2;
        memset(levels[i].data, 0xcd, sizeof(levels[i].data));
    }
    DWORD header[32] = {0};
    header[0] = 0x20534444;
    header[1] = 124;
    header[2] = 0x2100f | (depth == 2 ? 0x800000 : 0);
    header[3] = header[4] = 2;
    header[5] = 8;
    header[6] = depth;
    header[7] = nmips;
    header[19] = 32;
    header[20] = 0x41;
    header[22] = 32;
    header[23] = 0xff0000;
    header[24] = 0xff00;
    header[25] = 0xff;
    header[26] = 0xff000000;
    header[27] = 0x401008;
    header[28] = faces == 6 ? 0xfe00 : (depth == 2 ? 0x200000 : 0);
    memcpy(p, header, sizeof(header));
    UINT n = 128;
    for (UINT f = 0; f < faces; ++f) {
        for (UINT z = 0; z < depth; ++z)
            for (UINT i = 0; i < 4; ++i) {
                p[n++] = (BYTE)(10 + f);
                p[n++] = (BYTE)z;
                p[n++] = 30;
                p[n++] = 255;
            }
        if (nmips == 2) {
            p[n++] = (BYTE)(210 + f);
            p[n++] = 101;
            p[n++] = 102;
            p[n++] = 255;
        }
    }
    return n;
}

int main(void) {
    HMODULE lib = LoadLibraryA("d3dx9_43.dll");
    CHECK(lib);
    load2d_t load2d = (void *)GetProcAddress(lib, "D3DXCreateTextureFromFileInMemoryEx");
    loadcube_t loadcube = (void *)GetProcAddress(lib, "D3DXCreateCubeTextureFromFileInMemoryEx");
    loadvol_t loadvol = (void *)GetProcAddress(lib, "D3DXCreateVolumeTextureFromFileInMemoryEx");
    CHECK(load2d && loadcube && loadvol);
    IDirect3D9Vtbl pvt = {.Release = release_parent, .CheckDeviceFormat = check_format};
    IDirect3DDevice9Vtbl dvt = {.GetDirect3D = get_parent,
                                .GetCreationParameters = get_params,
                                .GetDeviceCaps = get_caps,
                                .GetDisplayMode = get_mode,
                                .CreateTexture = create_2d,
                                .CreateCubeTexture = create_cube,
                                .CreateVolumeTexture = create_volume};
    IDirect3DTexture9Vtbl tvt = {.Release = tex_release,
                                 .GetType = tex_type,
                                 .GetLevelCount = tex_count,
                                 .GetLevelDesc = tex_level,
                                 .GetSurfaceLevel = get_surface};
    IDirect3DCubeTexture9Vtbl cvt = {.Release = cube_release,
                                     .GetType = cube_type,
                                     .GetLevelCount = cube_count,
                                     .GetLevelDesc = cube_level,
                                     .GetCubeMapSurface = get_face};
    IDirect3DVolumeTexture9Vtbl vtx = {.Release = volume_release,
                                       .GetType = volume_type,
                                       .GetLevelCount = volume_count,
                                       .GetLevelDesc = volume_level,
                                       .GetVolumeLevel = get_volume};
    parent.lpVtbl = &pvt;
    device.lpVtbl = &dvt;
    tex.lpVtbl = &tvt;
    cube.lpVtbl = &cvt;
    vol.lpVtbl = &vtx;
    BYTE bytes[260] = {0};
    BYTE *data = bytes + 1;
    struct {
        UINT64 pre;
        D3DXIMAGE_INFO image;
        UINT post;
    } info = {GUARD, {0}, 0x12345678};
    struct {
        UINT64 pre;
        union {
            IDirect3DTexture9 *t;
            IDirect3DCubeTexture9 *c;
            IDirect3DVolumeTexture9 *v;
        };
        UINT64 post;
    } out = {GUARD, {NULL}, GUARD};
    PALETTEENTRY pal[256];
    memset(pal, 0x5a, sizeof(pal));
    UINT n = make_dds(data, D3DRTYPE_TEXTURE, 1);
    out.t = (void *)0xdeadbeef;
    HRESULT hr = load2d(&device, data, n, 2, 2, 2, 0, D3DFMT_A8R8G8B8, WIDE(1), WIDE(0), WIDE(5), WIDE(0),
                        &info.image, pal, &out.t);
    CHECK(hr == D3DERR_INVALIDCALL && out.t == (void *)0xdeadbeef && !creates);
    hr = load2d(&device, data, n, 2, 2, 2, 0, D3DFMT_A8R8G8B8, WIDE(1), WIDE(2), WIDE(5), WIDE(0xff1e000a),
                &info.image, pal, &out.t);
    CHECK(!bad && hr == S_OK && out.t == &tex && info.image.MipLevels == 1 && info.image.Width == 2);
    CHECK(!memcmp(levels[0].data + 1, "\0\0\0\0", 4) && levels[0].data[9] == 0xcd);
    CHECK(!memcmp(levels[1].data + 1, "\0\0\0\0", 4) && levels[1].data[5] == 0xcd);
    CHECK(out.t->lpVtbl->Release(out.t) == 0 && balanced());
    n = make_dds(data, D3DRTYPE_CUBETEXTURE, 2);
    hr = loadcube(&device, data, n, 2, 2, 0, D3DFMT_A8R8G8B8, D3DPOOL_MANAGED, WIDE(2), WIDE(2), WIDE(0),
                  &info.image, pal, &out.c);
    CHECK(!bad && hr == S_OK && out.c == &cube && info.image.ResourceType == kind &&
          info.image.MipLevels == 2);
    for (UINT f = 0; f < 6; ++f) {
        CHECK(levels[2 * f].data[1] == 10 + f && levels[2 * f].data[13] == 10 + f &&
              levels[2 * f].data[9] == 0xcd);
        CHECK(levels[2 * f + 1].data[1] == 210 + f && levels[2 * f + 1].data[2] == 101);
    }
    CHECK(out.c->lpVtbl->Release(out.c) == 0 && balanced());
    levels[10].fail = TRUE;
    info.image.Width = 999;
    hr = loadcube(&device, data, n, 2, 2, 0, D3DFMT_A8R8G8B8, D3DPOOL_MANAGED, WIDE(2), WIDE(2), WIDE(0),
                  &info.image, pal, &out.c);
    CHECK(hr == E_FAIL && !out.c && info.image.Width == 999 && balanced());
    n = make_dds(data, D3DRTYPE_VOLUMETEXTURE, 2);
    hr = loadvol(&device, data, n, 2, 2, 2, 2, 0, WIDE(21), WIDE(1), WIDE(2), WIDE(2), WIDE(0), &info.image,
                 pal, &out.v);
    CHECK(!bad && hr == S_OK && out.v == &vol && info.image.ResourceType == kind && info.image.Depth == 2);
    CHECK(levels[0].data[1] == 10 && levels[0].data[2] == 0 && levels[0].data[33] == 10 &&
          levels[0].data[34] == 1);
    CHECK(levels[0].data[21] == 0xcd && levels[1].data[1] == 210 && levels[1].data[2] == 101);
    CHECK(out.v->lpVtbl->Release(out.v) == 0 && balanced());
    CHECK(out.pre == GUARD && out.post == GUARD && info.pre == GUARD && info.post == 0x12345678);
    CHECK(pal[0].peRed == 0x5a && pal[255].peFlags == 0x5a && creates == 4 && releases == 4);
    CHECK(FreeLibrary(lib));
    puts("PASS d3dx9_texture_load");
    return 0;
}
