// Validate the patch index stream through a caller-supplied Win64 COM table.
#undef _WIN32_WINNT
#include "check.h"
#include <d3dx9.h>
static BYTE bytes[14];
static unsigned locked, fail;
static DWORD WINAPI patches(ID3DXPatchMesh *self) {
    (void)self;
    return 2;
}
static DWORD WINAPI vertices(ID3DXPatchMesh *self) {
    (void)self;
    return 6;
}
static DWORD WINAPI corners(ID3DXPatchMesh *self) {
    (void)self;
    return 3;
}
static HRESULT WINAPI lock_indices(ID3DXPatchMesh *self, DWORD flags, void **out) {
    (void)self;
    if (fail == 1 || locked || flags != D3DLOCK_READONLY || !out)
        return E_FAIL;
    locked = 1;
    *out = bytes + 1;
    return S_OK;
}
static HRESULT WINAPI unlock_indices(ID3DXPatchMesh *self) {
    (void)self;
    if (!locked)
        return E_UNEXPECTED;
    locked = 0;
    return fail == 2 ? E_FAIL : S_OK;
}
int main(void) {
    HMODULE lib = LoadLibraryW(L"d3dx9_43.dll");
    CHECK(lib);
    __typeof__(&D3DXValidPatchMesh) validate = (void *)GetProcAddress(lib, "D3DXValidPatchMesh");
    CHECK(validate);
    ID3DXPatchMeshVtbl vtable = {.GetNumPatches = patches,
                                 .GetNumVertices = vertices,
                                 .GetControlVerticesPerPatch = corners,
                                 .LockIndexBuffer = lock_indices,
                                 .UnlockIndexBuffer = unlock_indices};
    ID3DXPatchMesh mesh = {&vtable};
    DWORD v = 90, p = 91;
    WORD valid[] = {0, 0, 2, 3, 4, 5}, invalid[] = {0, 6, 7, 3, 65535, 5}, repeats[] = {0, 6, 2, 3, 6, 5};
    ID3DXBuffer *err = (void *)(uintptr_t)1;
    memcpy(bytes + 1, valid, sizeof valid);
    CHECK(validate(&mesh, NULL, &p, NULL) == D3DERR_INVALIDCALL && p == 91);
    CHECK(validate(&mesh, &v, NULL, NULL) == D3DERR_INVALIDCALL && v == 90);
    CHECK(validate(&mesh, &v, &p, &err) == S_OK && !v && !p && !err && !locked);
    memcpy(bytes + 1, invalid, sizeof invalid);
    CHECK(validate(&mesh, &v, &p, &err) == D3DERR_INVALIDCALL && v == 3 && p == 2 && err && !locked);
    char *str = err->lpVtbl->GetBufferPointer(err);
    DWORD size = err->lpVtbl->GetBufferSize(err);
    CHECK(str && size > 1 && str[size - 1] == 0 && strstr(str, "index 6"));
    CHECK(err->lpVtbl->Release(err) == 0);
    memcpy(bytes + 1, repeats, sizeof repeats);
    v = 90;
    p = 91;
    CHECK(validate(&mesh, &v, &p, NULL) == D3DERR_INVALIDCALL && v == 90 && p == 91 && !locked);
    memcpy(bytes + 1, invalid, sizeof invalid);
    for (fail = 1; fail <= 2; ++fail)
        CHECK(validate(&mesh, &v, &p, NULL) == E_FAIL && !locked && v == 90 && p == 91);
    CHECK(FreeLibrary(lib));
    puts("PASS d3dx9_valid_patch");
    return 0;
}
