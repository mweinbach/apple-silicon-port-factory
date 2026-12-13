#undef _WIN32_WINNT
#include "check.h"
#include <d3dx9.h>

/* Self-contained PE resources: ID 303 is RT_BITMAP (DIB), 404 is
 * RT_RCDATA (complete BMP). This keeps the guest test memory-only. */
__asm__(".section .rsrc$01,\"dr\"\n"
        ".balign 4\n"
        ".long 0,0,0,0x00020000, 2,0x80000020,10,0x80000038\n"
        ".long 0,0,0,0x00010000, 303,0x80000050\n"
        ".long 0,0,0,0x00010000, 404,0x80000068\n"
        ".long 0,0,0,0x00010000, 0x409,0x80\n"
        ".long 0,0,0,0x00010000, 0x409,0x90\n"
        ".rva surface_dib\n"
        ".long 48,0,0\n"
        ".rva surface_bmp\n"
        ".long 62,0,0\n"
        ".section .rdata,\"dr\"\n"
        ".balign 4\n"
        "surface_bmp:\n"
        ".byte 66,77\n"
        ".long 62,0,54\n"
        "surface_dib:\n"
        ".long 40,2,1,0x00180001,0,8,0,0,0,0\n"
        ".byte 1,2,3,4,5,6,77,77\n"
        ".text\n");

static unsigned char bytes[14];
static unsigned reads, writes, unlocks;
static int held;
static HRESULT WINAPI describe(IDirect3DSurface9 *self, D3DSURFACE_DESC *out) {
    (void)self;
    memset(out, 0, sizeof(*out));
    out->Format = D3DFMT_A8R8G8B8;
    out->Type = D3DRTYPE_SURFACE;
    out->Width = 2;
    out->Height = 1;
    return S_OK;
}
static HRESULT WINAPI map(IDirect3DSurface9 *self, D3DLOCKED_RECT *out, const RECT *rect, DWORD flags) {
    (void)self;
    if (held || rect || (flags && flags != D3DLOCK_READONLY))
        return E_FAIL;
    if (flags)
        ++reads;
    else
        ++writes;
    held = 1;
    out->pBits = bytes + 1;
    out->Pitch = 12;
    return S_OK;
}
static HRESULT WINAPI unmap(IDirect3DSurface9 *self) {
    (void)self;
    if (!held)
        return E_FAIL;
    held = 0;
    ++unlocks;
    return S_OK;
}
static IDirect3DSurface9Vtbl table = {.GetDesc = describe, .LockRect = map, .UnlockRect = unmap};

#define PROC(name)                                                \
    __typeof__(&D3DXLoadSurfaceFrom##name) fn_##name =            \
        (void *)GetProcAddress(dll, "D3DXLoadSurfaceFrom" #name); \
    CHECK(fn_##name)

int main(void) {
    HMODULE dll = LoadLibraryA("d3dx9_43.dll");
    CHECK(dll);
    PROC(Memory);
    PROC(Surface);
    PROC(FileInMemory);
    PROC(FileA);
    PROC(FileW);
    PROC(ResourceA);
    PROC(ResourceW);

    IDirect3DSurface9 surf = {&table};
    RECT full = {0, 0, 2, 1}, first = {0, 0, 1, 1}, last = {1, 0, 2, 1};
    D3DCOLOR colors[] = {0xff332211u, 0xbb332211u};
    const unsigned char keyed[] = {0, 0, 0, 0, 0x11, 0x22, 0x33, 0xbb};
    const unsigned char image[] = {1, 2, 3, 255, 4, 5, 6, 255};
    memset(bytes, 0xa5, sizeof(bytes));
    CHECK(fn_Memory(&surf, NULL, NULL, colors, D3DFMT_A8R8G8B8, 8, NULL, &full, D3DX_FILTER_NONE,
                    0xff332211u) == S_OK);
    CHECK(!memcmp(bytes + 1, keyed, 8) && bytes[0] == 0xa5 && bytes[9] == 0xa5);
    CHECK(fn_Memory(&surf, NULL, NULL, colors, D3DFMT_A8R8G8B8, 8, NULL, &full, 0, 0) == D3DERR_INVALIDCALL);
    CHECK(fn_Surface(&surf, NULL, &first, &surf, NULL, &last, 0, 0) == D3DERR_INVALIDCALL);
    CHECK(fn_Surface(&surf, NULL, &first, &surf, NULL, &last, D3DX_DEFAULT, 0) == S_OK);
    CHECK(!memcmp(bytes + 1, keyed + 4, 4) && reads == 1 && writes == 2 && unlocks == 3);
    CHECK(fn_FileA(&surf, NULL, NULL, NULL, NULL, D3DX_DEFAULT, 0, NULL) == D3DERR_INVALIDCALL);
    CHECK(fn_FileW(&surf, NULL, NULL, NULL, NULL, D3DX_DEFAULT, 0, NULL) == D3DERR_INVALIDCALL);

    static const unsigned char tga[] = {0, 0, 2, 0, 0,  0,    0, 0, 0, 0, 0, 0,
                                        2, 0, 1, 0, 24, 0x20, 1, 2, 3, 4, 5, 6};
    D3DXIMAGE_INFO info = {0};
    CHECK(fn_FileInMemory(&surf, NULL, NULL, tga, sizeof(tga) - 1, NULL, D3DX_DEFAULT, 0, &info) ==
          D3DXERR_INVALIDDATA);
    CHECK(info.Width == 0);
    CHECK(fn_FileInMemory(&surf, NULL, NULL, tga, sizeof(tga), NULL, D3DX_DEFAULT, 0, &info) == S_OK);
    CHECK(info.Width == 2 && info.Height == 1 && info.Format == D3DFMT_R8G8B8 &&
          info.ImageFileFormat == D3DXIFF_TGA);
    CHECK(!memcmp(bytes + 1, image, 8));

    CHECK(fn_ResourceA(&surf, NULL, NULL, NULL, MAKEINTRESOURCEA(303), NULL, D3DX_DEFAULT, 0, &info) == S_OK);
    CHECK(info.ImageFileFormat == D3DXIFF_DIB && !memcmp(bytes + 1, image, 8));
    CHECK(fn_ResourceW(&surf, NULL, NULL, NULL, L"#404", NULL, D3DX_DEFAULT, 0xff030201u, &info) == S_OK);
    CHECK(info.ImageFileFormat == D3DXIFF_BMP && !memcmp(bytes + 1, keyed, 4) &&
          !memcmp(bytes + 5, image + 4, 4));
    CHECK(!held && unlocks == 6 && writes == 5 && reads == 1 && bytes[9] == 0xa5);
    CHECK(FreeLibrary(dll));
    puts("D3DX surface loads OK");
    puts("PASS d3dx9_surface_load");
    return 0;
}
