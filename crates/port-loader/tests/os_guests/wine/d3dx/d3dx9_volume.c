// Caller-owned, padded volume levels. No GPU or filesystem access.
#undef _WIN32_WINNT
#include "check.h"
#include <d3dx9.h>

// D3DXLoadVolumeFromResource is documented for RT_BITMAP, represented
// by a DIB payload. Embed a two-pixel test image without an external file.
__asm__(".section .rsrc$01,\"dr\"\n"
        ".balign 4\n"
        ".long 0,0,0,0x00010000, 2,0x80000018\n"
        ".long 0,0,0,0x00010000, 97,0x80000030\n"
        ".long 0,0,0,0x00010000, 0x409,0x48\n"
        ".rva volume_dib\n"
        ".long 48,0,0\n"
        ".section .rdata,\"dr\"\n"
        ".balign 4\n"
        "volume_dib:\n"
        ".long 40,2,1,0x00180001,0,8,0,0,0,0\n"
        ".byte 1,2,3,4,5,6,0,0\n"
        ".text\n");

#define BIND(sym)                                                  \
    __typeof__(&sym) fn_##sym = (void *)GetProcAddress(lib, #sym); \
    CHECK(fn_##sym)
#define BAD_IF(x)           \
    do {                    \
        if (x) {            \
            bad = __LINE__; \
            return E_FAIL;  \
        }                   \
    } while (0)
typedef struct {
    IDirect3DVolume9 iface;
    BYTE data[64];
    UINT size, refs, releases, reads, writes, unlocks;
    BOOL fail_unlock, short_pitch;
} View;
static View levels[2];
static IDirect3DVolumeTexture9 texture;
static UINT bad;

static ULONG WINAPI release(IDirect3DVolume9 *self) {
    View *v = (View *)self;
    BAD_IF(!v->refs || v->reads + v->writes != v->unlocks);
    ++v->releases;
    return --v->refs;
}
static HRESULT WINAPI describe(IDirect3DVolume9 *self, D3DVOLUME_DESC *out) {
    View *v = (View *)self;
    BAD_IF(!out || (v != levels && v != levels + 1));
    *out = (D3DVOLUME_DESC){.Format = D3DFMT_A8R8G8B8,
                            .Type = D3DRTYPE_VOLUME,
                            .Width = v->size,
                            .Height = v->size,
                            .Depth = v->size};
    return S_OK;
}
static HRESULT WINAPI lock_box(IDirect3DVolume9 *self, D3DLOCKED_BOX *out, const D3DBOX *box, DWORD flags) {
    View *v = (View *)self;
    BAD_IF(!out || box || v->reads + v->writes != v->unlocks);
    BAD_IF(flags && flags != D3DLOCK_READONLY);
    if (flags)
        ++v->reads;
    else
        ++v->writes;
    *out = (D3DLOCKED_BOX){.RowPitch = 11, .SlicePitch = v->short_pitch ? 18 : 27, .pBits = v->data + 1};
    return S_OK;
}
static HRESULT WINAPI unlock_box(IDirect3DVolume9 *self) {
    View *v = (View *)self;
    BAD_IF(v->reads + v->writes != v->unlocks + 1);
    ++v->unlocks;
    return v->fail_unlock ? E_FAIL : S_OK;
}
static D3DRESOURCETYPE WINAPI kind(IDirect3DVolumeTexture9 *self) {
    return self == &texture ? D3DRTYPE_VOLUMETEXTURE : 0;
}
static DWORD WINAPI count(IDirect3DVolumeTexture9 *self) {
    return self == &texture ? 2 : 0;
}
static HRESULT WINAPI level_desc(IDirect3DVolumeTexture9 *self, UINT index, D3DVOLUME_DESC *out) {
    BAD_IF(self != &texture || index >= 2);
    return describe(&levels[index].iface, out);
}
static HRESULT WINAPI get_level(IDirect3DVolumeTexture9 *self, UINT index, IDirect3DVolume9 **out) {
    BAD_IF(self != &texture || index >= 2 || !out || levels[index].refs);
    *out = &levels[index].iface;
    ++levels[index].refs;
    return S_OK;
}
static DWORD pixel(UINT mip, UINT x, UINT y, UINT z) {
    DWORD word;
    memcpy(&word, levels[mip].data + 1 + x * 4 + y * 11 + z * 27, 4);
    return word;
}
int main(void) {
    HMODULE lib = LoadLibraryA("d3dx9_43.dll");
    CHECK(lib);
    BIND(D3DXLoadVolumeFromMemory);
    BIND(D3DXLoadVolumeFromVolume);
    BIND(D3DXLoadVolumeFromFileInMemory);
    BIND(D3DXLoadVolumeFromFileA);
    BIND(D3DXLoadVolumeFromFileW);
    BIND(D3DXLoadVolumeFromResourceA);
    BIND(D3DXLoadVolumeFromResourceW);
    BIND(D3DXFilterTexture);
    IDirect3DVolume9Vtbl vtbl = {
        .Release = release, .GetDesc = describe, .LockBox = lock_box, .UnlockBox = unlock_box};
    IDirect3DVolumeTexture9Vtbl tvtbl = {
        .GetType = kind, .GetLevelCount = count, .GetLevelDesc = level_desc, .GetVolumeLevel = get_level};
    texture.lpVtbl = &tvtbl;
    for (UINT i = 0; i < 2; ++i) {
        levels[i].iface.lpVtbl = &vtbl;
        levels[i].size = 2 - i;
        memset(levels[i].data, 0xcc, sizeof levels[i].data);
    }
    IDirect3DVolume9 *dst = &levels[0].iface;
    D3DBOX full = {0, 0, 2, 2, 0, 2}, first = {0, 0, 2, 2, 0, 1}, second = {0, 0, 2, 2, 1, 2};
    D3DCOLOR pixels[8];
    for (UINT i = 0; i < 8; ++i)
        pixels[i] = 0xff003545u | (i << 21);
    BYTE box_raw[sizeof(D3DBOX) + 1];
    memcpy(box_raw + 1, &full, sizeof(full));
    CHECK(fn_D3DXLoadVolumeFromMemory(dst, NULL, NULL, pixels, D3DFMT_A8R8G8B8, 8, 16, NULL,
                                      (const D3DBOX *)(box_raw + 1), D3DX_FILTER_NONE, pixels[1]) == S_OK);
    CHECK(!bad && levels[0].writes == 1 && levels[0].unlocks == 1);
    CHECK(pixel(0, 0, 0, 0) == pixels[0] && pixel(0, 1, 0, 0) == 0 && pixel(0, 1, 1, 1) == pixels[7]);
    CHECK(levels[0].data[0] == 0xcc && levels[0].data[9] == 0xcc && levels[0].data[20] == 0xcc);
    CHECK(fn_D3DXLoadVolumeFromMemory(dst, NULL, NULL, pixels, D3DFMT_A8R8G8B8, 8, 16, NULL, &full, 6, 0) ==
          D3DERR_INVALIDCALL);
    CHECK(fn_D3DXLoadVolumeFromMemory(dst, NULL, NULL, pixels, D3DFMT_UNKNOWN, 8, 16, NULL, &full, 1, 0) ==
          E_FAIL);
    CHECK(fn_D3DXLoadVolumeFromVolume(dst, NULL, &second, dst, NULL, &first, D3DX_DEFAULT, 0) == S_OK);
    CHECK(!bad && levels[0].reads == 1 && levels[0].writes == 2 && levels[0].unlocks == 3);
    CHECK(pixel(0, 1, 0, 1) == 0 && pixel(0, 1, 1, 1) == pixels[3]);
    CHECK(fn_D3DXLoadVolumeFromFileA(dst, NULL, NULL, NULL, NULL, D3DX_DEFAULT, 0, NULL) ==
          D3DERR_INVALIDCALL);
    CHECK(fn_D3DXLoadVolumeFromFileW(dst, NULL, NULL, NULL, NULL, D3DX_DEFAULT, 0, NULL) ==
          D3DERR_INVALIDCALL);
    D3DXIMAGE_INFO info = {0};
    CHECK(fn_D3DXLoadVolumeFromResourceA(dst, NULL, NULL, NULL, MAKEINTRESOURCEA(97), NULL, D3DX_FILTER_NONE,
                                         0, &info) == S_OK);
    CHECK(info.Width == 2 && info.Height == 1 && info.Depth == 1 && info.ImageFileFormat == D3DXIFF_DIB);
    CHECK(pixel(0, 0, 0, 0) == 0xff030201 && pixel(0, 1, 0, 0) == 0xff060504 && pixel(0, 0, 0, 1) == 0);
    CHECK(fn_D3DXLoadVolumeFromResourceW(dst, NULL, NULL, NULL, L"#97", NULL, D3DX_FILTER_NONE, 0xff030201,
                                         &info) == S_OK);
    CHECK(pixel(0, 0, 0, 0) == 0 && pixel(0, 1, 0, 0) == 0xff060504);
    CHECK(fn_D3DXLoadVolumeFromResourceW(dst, NULL, NULL, NULL, L"#98", NULL, D3DX_FILTER_NONE, 0, &info) ==
          D3DXERR_INVALIDDATA);

    DWORD dds[40] = {0x20534444, 124, 0x80100f, 2,          2,      8,    2,          1,      [19] = 32,
                     0x41,       0,   32,       0x00ff0000, 0xff00, 0xff, 0xff000000, 0x1008, 0x200000};
    memcpy(dds + 32, pixels, sizeof pixels);
    BYTE raw[sizeof(info) + 1];
    memset(raw, 0xcc, sizeof raw);
    D3DXIMAGE_INFO *meta = (D3DXIMAGE_INFO *)(raw + 1);
    CHECK(fn_D3DXLoadVolumeFromFileInMemory(dst, NULL, NULL, dds, sizeof(dds) - 1, NULL, D3DX_DEFAULT, 0,
                                            meta) == D3DXERR_INVALIDDATA);
    levels[0].fail_unlock = TRUE;
    CHECK(fn_D3DXLoadVolumeFromFileInMemory(dst, NULL, NULL, dds, sizeof(dds), NULL, D3DX_DEFAULT, 0, meta) ==
          E_FAIL);
    CHECK(raw[1] == 0xcc);
    levels[0].fail_unlock = FALSE;
    CHECK(fn_D3DXLoadVolumeFromFileInMemory(dst, NULL, NULL, dds, sizeof(dds), NULL, D3DX_DEFAULT, 0, meta) ==
          S_OK);
    memcpy(&info, raw + 1, sizeof info);
    CHECK(raw[0] == 0xcc && info.Width == 2 && info.Height == 2 && info.Depth == 2 && info.MipLevels == 1);
    CHECK(info.ResourceType == D3DRTYPE_VOLUMETEXTURE && info.Format == D3DFMT_A8R8G8B8 &&
          info.ImageFileFormat == D3DXIFF_DDS);
    CHECK(pixel(0, 1, 1, 1) == pixels[7]);
    IDirect3DBaseTexture9 *base = (IDirect3DBaseTexture9 *)&texture;
    CHECK(fn_D3DXFilterTexture(base, NULL, 2, D3DX_FILTER_BOX) == D3DERR_INVALIDCALL);
    CHECK(fn_D3DXFilterTexture(base, NULL, D3DX_DEFAULT, D3DX_DEFAULT) == S_OK);
    CHECK(!bad && pixel(1, 0, 0, 0) == 0xff703545 && levels[1].writes == 1);
    CHECK(levels[0].releases == 1 && levels[1].releases == 1 && !levels[0].refs && !levels[1].refs);
    levels[0].short_pitch = TRUE;
    CHECK(fn_D3DXFilterTexture(base, NULL, 0, D3DX_FILTER_POINT) == D3DERR_INVALIDCALL);
    CHECK(!bad && levels[1].writes == 1 && levels[0].releases == 2 && levels[1].releases == 2);
    CHECK(levels[0].unlocks == levels[0].reads + levels[0].writes && levels[1].unlocks == 1);
    CHECK(FreeLibrary(lib));
    puts("PASS d3dx9_volume");
    return 0;
}
