// CPU-only D3DXSaveVolumeToFileInMemory. Verifies sub-box packing and
// ID3DXBuffer ownership without writing to a host or guest filesystem.
#undef _WIN32_WINNT
#include "check.h"
#include <d3dx9.h>
static IDirect3DVolume9 volume;
static BYTE padded[40];
static UINT locks, unlocks, bad;
static BOOL fail_unlock;
#define BAD_IF(x)           \
    do {                    \
        if (x) {            \
            bad = __LINE__; \
            return E_FAIL;  \
        }                   \
    } while (0)
static HRESULT WINAPI get_desc(IDirect3DVolume9 *self, D3DVOLUME_DESC *out) {
    BAD_IF(self != &volume || !out);
    *out = (D3DVOLUME_DESC){
        .Format = D3DFMT_A8R8G8B8, .Type = D3DRTYPE_VOLUME, .Width = 3, .Height = 1, .Depth = 2};
    return S_OK;
}
static HRESULT WINAPI lock_box(IDirect3DVolume9 *self, D3DLOCKED_BOX *out, const D3DBOX *area, DWORD flags) {
    BAD_IF(self != &volume || !out || area != NULL || flags != D3DLOCK_READONLY || locks != unlocks);
    *out = (D3DLOCKED_BOX){.RowPitch = 14, .SlicePitch = 17, .pBits = padded + 1};
    ++locks;
    return S_OK;
}
static HRESULT WINAPI unlock_box(IDirect3DVolume9 *self) {
    BAD_IF(self != &volume || locks != unlocks + 1);
    ++unlocks;
    return fail_unlock ? E_FAIL : S_OK;
}
static DWORD word_at(const BYTE *data, size_t offset) {
    DWORD value;
    memcpy(&value, data + offset, 4);
    return value;
}
int main(void) {
    HMODULE lib = LoadLibraryA("d3dx9_43.dll");
    CHECK(lib);
    __typeof__(&D3DXSaveVolumeToFileInMemory) save =
        (void *)GetProcAddress(lib, "D3DXSaveVolumeToFileInMemory");
    CHECK(save);
    IDirect3DVolume9Vtbl vt = {.GetDesc = get_desc, .LockBox = lock_box, .UnlockBox = unlock_box};
    volume.lpVtbl = &vt;
    const BYTE front[8] = {1, 2, 3, 255, 4, 5, 6, 255}, back[8] = {7, 8, 9, 255, 10, 11, 12, 255};
    memset(padded, 0xcc, sizeof padded);
    memcpy(padded + 5, front, 8);
    memcpy(padded + 22, back, 8);
    BYTE raw[sizeof(ID3DXBuffer *) + 1];
    memset(raw, 0xa5, sizeof raw);
    ID3DXBuffer **out = (ID3DXBuffer **)(raw + 1), *blob;
    D3DBOX area = {1, 0, 3, 1, 0, 2};
    for (UINT i = 0; i < 4; i++) {
        area.Front = i & 1;
        BOOL dds = i < 2;
        CHECK(save(out, dds ? D3DXIFF_DDS : D3DXIFF_TGA, &volume, NULL, &area) == S_OK);
        memcpy(&blob, raw + 1, sizeof blob);
        CHECK(raw[0] == 0xa5 && blob);
        DWORD size = blob->lpVtbl->GetBufferSize(blob);
        const BYTE *data = blob->lpVtbl->GetBufferPointer(blob);
        CHECK(data && !bad && locks == i + 1 && unlocks == locks);
        if (dds) {
            CHECK(size == 128 + (i ? 8 : 16) && !memcmp(data, "DDS ", 4));
            CHECK(word_at(data, 4) == 124 && word_at(data, 8) == (i ? 0x1007u : 0x801007u));
            CHECK(word_at(data, 12) == 1 && word_at(data, 16) == 2);
            CHECK(!word_at(data, 20) && word_at(data, 24) == (i ? 0u : 2u) && !word_at(data, 28));
            CHECK(word_at(data, 76) == 32 && word_at(data, 80) == 0x41 && word_at(data, 88) == 32);
            CHECK(word_at(data, 108) == 0x1002 && word_at(data, 112) == (i ? 0u : 0x200000u));
            CHECK(!memcmp(data + 128, i ? back : front, 8));
            if (!i)
                CHECK(!memcmp(data + 136, back, 8));
        } else {
            CHECK(size == 26 && data[2] == 2 && data[12] == 2 && data[14] == 1 && data[16] == 32 &&
                  data[17] == 0x28);
            CHECK(!memcmp(data + 18, (i & 1) ? back : front, 8));
        }
        CHECK(!blob->lpVtbl->Release(blob));
    }
    CHECK(save(NULL, D3DXIFF_DDS, &volume, NULL, NULL) == D3DERR_INVALIDCALL);
    blob = (void *)(uintptr_t)1;
    area.Front = 2;
    CHECK(save(&blob, D3DXIFF_DDS, &volume, NULL, &area) == D3DERR_INVALIDCALL);
    CHECK(!blob && locks == 4);
    fail_unlock = TRUE;
    blob = (void *)(uintptr_t)1;
    CHECK(save(&blob, D3DXIFF_DDS, &volume, NULL, NULL) == E_FAIL);
    CHECK(!bad && !blob && locks == 5 && locks == unlocks);
    CHECK(FreeLibrary(lib));
    puts("PASS d3dx9_volume_save");
    return 0;
}
