#undef _WIN32_WINNT
#include "check.h"
#include <d3dx9.h>

struct mip {
    IDirect3DSurface9 surface;
    UINT edge;
    UINT refs;
    unsigned reads;
    unsigned unlocks;
    unsigned char data[24];
};
static struct mip levels[2];
static ULONG WINAPI release(IDirect3DSurface9 *self) {
    struct mip *m = (void *)self;
    return --m->refs;
}
static HRESULT WINAPI describe(IDirect3DSurface9 *self, D3DSURFACE_DESC *out) {
    struct mip *m = (void *)self;
    memset(out, 0, sizeof(*out));
    out->Format = D3DFMT_A8R8G8B8;
    out->Width = out->Height = m->edge;
    out->Type = D3DRTYPE_SURFACE;
    return S_OK;
}
static HRESULT WINAPI map(IDirect3DSurface9 *self, D3DLOCKED_RECT *out, const RECT *r, DWORD flags) {
    struct mip *m = (void *)self;
    if (m->reads != m->unlocks || r || flags != D3DLOCK_READONLY)
        return E_FAIL;
    ++m->reads;
    out->pBits = m->data + 1;
    out->Pitch = 9;
    return S_OK;
}
static HRESULT WINAPI unmap(IDirect3DSurface9 *self) {
    struct mip *m = (void *)self;
    if (m->reads != m->unlocks + 1)
        return E_FAIL;
    ++m->unlocks;
    return S_OK;
}
static IDirect3DSurface9Vtbl surf_table = {
    .Release = release, .GetDesc = describe, .LockRect = map, .UnlockRect = unmap};
static D3DRESOURCETYPE WINAPI kind(IDirect3DTexture9 *self) {
    (void)self;
    return D3DRTYPE_TEXTURE;
}
static DWORD WINAPI count(IDirect3DTexture9 *self) {
    (void)self;
    return 2;
}
static HRESULT WINAPI level_desc(IDirect3DTexture9 *self, UINT index, D3DSURFACE_DESC *out) {
    (void)self;
    return index > 1 ? E_FAIL : describe(&levels[index].surface, out);
}
static HRESULT WINAPI get_level(IDirect3DTexture9 *self, UINT index, IDirect3DSurface9 **out) {
    (void)self;
    if (index > 1 || levels[index].refs)
        return E_FAIL;
    ++levels[index].refs;
    *out = &levels[index].surface;
    return S_OK;
}
static IDirect3DTexture9Vtbl texture_table = {
    .GetType = kind, .GetLevelCount = count, .GetLevelDesc = level_desc, .GetSurfaceLevel = get_level};

int main(void) {
    HMODULE dll = LoadLibraryA("d3dx9_43.dll");
    CHECK(dll);
    __typeof__(&D3DXSaveSurfaceToFileInMemory) surface =
        (void *)GetProcAddress(dll, "D3DXSaveSurfaceToFileInMemory");
    __typeof__(&D3DXSaveTextureToFileInMemory) texture =
        (void *)GetProcAddress(dll, "D3DXSaveTextureToFileInMemory");
    CHECK(surface && texture);
    IDirect3DTexture9 src = {&texture_table};
    for (unsigned i = 0; i < 2; ++i) {
        levels[i].surface.lpVtbl = &surf_table;
        levels[i].edge = 2 - i;
        for (unsigned j = 0; j < 24; ++j)
            levels[i].data[j] = 100 * i + j;
    }
    RECT r = {1, 0, 2, 2};
    ID3DXBuffer *buf = NULL;
    CHECK(surface(&buf, D3DXIFF_TGA, &levels[0].surface, NULL, &r) == S_OK);
    CHECK(buf && buf->lpVtbl->GetBufferSize(buf) == 26);
    const unsigned char *p = buf->lpVtbl->GetBufferPointer(buf);
    static const unsigned char crop[] = {1, 0, 2, 0, 32, 0x28, 5, 6, 7, 8, 14, 15, 16, 17};
    CHECK(p && !memcmp(p + 12, crop, sizeof(crop)));
    CHECK(buf->lpVtbl->Release(buf) == 0);
    buf = NULL;
    CHECK(texture(&buf, D3DXIFF_DDS, (IDirect3DBaseTexture9 *)&src, NULL) == S_OK);
    CHECK(buf && buf->lpVtbl->GetBufferSize(buf) == 148);
    p = buf->lpVtbl->GetBufferPointer(buf);
    CHECK(p && !memcmp(p, "DDS ", 4) && p[28] == 2 && p[76] == 32);
    static const unsigned char texels[] = {1,  2,  3,  4,  5,  6,  7,   8,   10,  11,
                                           12, 13, 14, 15, 16, 17, 101, 102, 103, 104};
    CHECK(!memcmp(p + 128, texels, sizeof(texels)));
    const GUID buffer_iid = {0x8ba5fb08, 0x5195, 0x40e2, {0xac, 0x58, 0x0d, 0x98, 0x9c, 0x3a, 0x01, 0x02}};
    void *same = NULL;
    CHECK(buf->lpVtbl->QueryInterface(buf, &buffer_iid, &same) == S_OK && same == buf);
    CHECK(buf->lpVtbl->Release(buf) == 1);
    CHECK(buf->lpVtbl->Release(buf) == 0);
    CHECK(!levels[0].refs && !levels[1].refs);
    CHECK(levels[0].reads == 2 && levels[0].unlocks == 2);
    CHECK(levels[1].reads == 1 && levels[1].unlocks == 1);
    buf = NULL;
    r.left = -1;
    CHECK(surface(&buf, D3DXIFF_BMP, &levels[0].surface, NULL, &r) == D3DERR_INVALIDCALL);
    CHECK(!buf && levels[0].reads == 2);
    CHECK(FreeLibrary(dll));
    puts("D3DX in-memory saves OK");
    puts("PASS d3dx9_surface_save");
    return 0;
}
