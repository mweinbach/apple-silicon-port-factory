// D3DX9 triangle strips through a guest ID3DXBaseMesh and synthetic IB.
// No Direct3D runtime, graphics adapter, window, or files are required.
#undef _WIN32_WINNT
#include "check.h"
#include <d3dx9.h>

#define BIND(sym)                                                  \
    __typeof__(&sym) fn_##sym = (void *)GetProcAddress(lib, #sym); \
    CHECK(fn_##sym)
#define REJECT(x)           \
    do {                    \
        if (x) {            \
            bad = __LINE__; \
            return E_FAIL;  \
        }                   \
    } while (0)
static ID3DXBaseMesh mesh;
static IDirect3DDevice9 device;
static IDirect3DIndexBuffer9 target;
static BYTE input[49], output[129];
static DWORD high, device_refs = 1, output_refs, bad, fail_at, width, bytes;
static BOOL source_locked, target_locked;
static const IID buffer_id = {0x8ba5fb08, 0x5195, 0x40e2, {0xac, 0x58, 0x0d, 0x98, 0x9c, 0x3a, 1, 2}};
static const IID unknown_id = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const IID font_id = {0xd79dbb70, 0x5f21, 0x4d36, {0xbb, 0xc2, 0xff, 0x52, 0x5c, 0x21, 0x3c, 0xdc}};

static DWORD WINAPI faces(ID3DXBaseMesh *p) {
    REJECT(p != &mesh);
    return 4;
}
static DWORD WINAPI vertices(ID3DXBaseMesh *p) {
    REJECT(p != &mesh);
    return high + 3;
}
static DWORD WINAPI options(ID3DXBaseMesh *p) {
    REJECT(p != &mesh);
    return D3DXMESH_SYSTEMMEM | (width == 4 ? D3DXMESH_32BIT : 0);
}
static HRESULT WINAPI get_table(ID3DXBaseMesh *p, D3DXATTRIBUTERANGE *rows, DWORD *count) {
    REJECT(p != &mesh || !count);
    if (rows) {
        REJECT(*count < 2);
        const D3DXATTRIBUTERANGE table[] = {{2, 0, 1, 0, high + 1}, {7, 1, 3, 0, high + 3}};
        memcpy(rows, table, sizeof table);
    }
    *count = 2;
    return S_OK;
}
static HRESULT WINAPI lock_source(ID3DXBaseMesh *p, DWORD flags, void **data) {
    REJECT(p != &mesh || flags != D3DLOCK_READONLY || source_locked || !data);
    source_locked = TRUE;
    *data = input + 1;
    return S_OK;
}
static HRESULT WINAPI unlock_source(ID3DXBaseMesh *p) {
    REJECT(p != &mesh || !source_locked);
    source_locked = FALSE;
    return S_OK;
}
static HRESULT WINAPI get_device(ID3DXBaseMesh *p, IDirect3DDevice9 **out) {
    REJECT(p != &mesh || source_locked || !out || device_refs != 1);
    ++device_refs;
    *out = &device;
    return S_OK;
}
static ULONG WINAPI release_device(IDirect3DDevice9 *p) {
    REJECT(p != &device || device_refs <= 1);
    return --device_refs;
}
static HRESULT WINAPI create_ib(IDirect3DDevice9 *p, UINT n, DWORD usage, D3DFORMAT format, D3DPOOL pool,
                                IDirect3DIndexBuffer9 **out, HANDLE *shared) {
    REJECT(p != &device || device_refs != 2 || output_refs || !out || shared || n < 3 * width || n > 128 ||
           n % width);
    REJECT(usage != D3DUSAGE_WRITEONLY || pool != D3DPOOL_MANAGED ||
           format != (width == 2 ? D3DFMT_INDEX16 : D3DFMT_INDEX32));
    if (fail_at == 27)
        return E_FAIL;
    bytes = n;
    memset(output, 0xcc, sizeof output);
    *out = &target;
    output_refs = 1;
    return S_OK;
}
static HRESULT WINAPI lock_target(IDirect3DIndexBuffer9 *p, UINT offset, UINT length, void **data,
                                  DWORD flags) {
    REJECT(p != &target || output_refs != 1 || !data || flags || target_locked || offset || length);
    if (fail_at == 11)
        return E_FAIL;
    target_locked = TRUE;
    *data = output + 1;
    return S_OK;
}
static HRESULT WINAPI unlock_target(IDirect3DIndexBuffer9 *p) {
    REJECT(p != &target || !target_locked);
    target_locked = FALSE;
    return fail_at == 12 ? E_FAIL : S_OK;
}
static ULONG WINAPI release_target(IDirect3DIndexBuffer9 *p) {
    REJECT(p != &target || output_refs != 1 || target_locked);
    return --output_refs;
}
static DWORD at(DWORD i) {
    DWORD value = 0;
    memcpy(&value, output + 1 + i * width, width);
    return value;
}
static BOOL same(DWORD a, DWORD b, DWORD c, DWORD x, DWORD y, DWORD z) {
    return (a == x && b == y && c == z) || (a == y && b == z && c == x) || (a == z && b == x && c == y);
}
static BOOL verify(DWORD count, DWORD num, const DWORD *lengths) {
    DWORD seen = 0, cursor = 0;
    if (count * width != bytes || output[0] != 0xcc || !num || !lengths)
        return FALSE;
    for (DWORD k = 0; k < num; k++) {
        if (lengths[k] == 0 || lengths[k] > count || cursor + lengths[k] + 2 > count)
            return FALSE;
        for (DWORD i = 0; i < lengths[k]; i++) {
            DWORD a = at(cursor + i), b = at(cursor + i + 1 + (i & 1)), c = at(cursor + i + 2 - (i & 1));
            if (a == b || a == c || b == c)
                continue;
            DWORD mask = same(a, b, c, 0, 1, 2)                    ? 1
                         : same(a, b, c, 2, 1, 3)                  ? 2
                         : same(a, b, c, high, high + 1, high + 2) ? 4
                                                                   : 0;
            if (!mask || (seen & mask))
                return FALSE;
            seen |= mask;
        }
        cursor += lengths[k] + 2;
    }
    return cursor == count && seen == 7;
}
static BOOL idle(void) {
    return !bad && !source_locked && !target_locked && device_refs == 1 && !output_refs;
}
int main(void) {
    HMODULE lib = LoadLibraryW(L"d3dx9_43.dll");
    CHECK(lib);
    BIND(D3DXConvertMeshSubsetToSingleStrip);
    BIND(D3DXConvertMeshSubsetToStrips);
    BIND(D3DXCreateBuffer);
    ID3DXBuffer *buffer, *view;
    CHECK(fn_D3DXCreateBuffer(9, NULL) == D3DERR_INVALIDCALL);
    CHECK(fn_D3DXCreateBuffer(0, &buffer) == S_OK && buffer && buffer->lpVtbl->GetBufferSize(buffer) == 0);
    CHECK(buffer->lpVtbl->QueryInterface(buffer, &unknown_id, (void **)&view) == S_OK && view == buffer);
    CHECK(view->lpVtbl->Release(view) == 1);
    CHECK(buffer->lpVtbl->QueryInterface(buffer, &font_id, (void **)&view) == E_NOINTERFACE && view == NULL);
    CHECK(buffer->lpVtbl->Release(buffer) == 0);
    CHECK(fn_D3DXCreateBuffer(16, &buffer) == S_OK && buffer->lpVtbl->GetBufferSize(buffer) == 16);
    BYTE *base = buffer->lpVtbl->GetBufferPointer(buffer), *interior = base + 8;
    CHECK(base);
    memcpy(base, &interior, sizeof interior);
    memcpy(interior, "ok", 3);
    CHECK(buffer->lpVtbl->QueryInterface(buffer, &buffer_id, (void **)&view) == S_OK && view == buffer);
    CHECK(buffer->lpVtbl->Release(buffer) == 1);
    BYTE *second = view->lpVtbl->GetBufferPointer(view), *nested;
    CHECK(second == base);
    memcpy(&nested, second, sizeof nested);
    CHECK(nested == interior && !memcmp(nested, "ok", 3));
    CHECK(view->lpVtbl->Release(view) == 0);
    ID3DXBaseMeshVtbl mvt = {.GetNumFaces = faces,
                             .GetNumVertices = vertices,
                             .GetOptions = options,
                             .GetDevice = get_device,
                             .LockIndexBuffer = lock_source,
                             .UnlockIndexBuffer = unlock_source,
                             .GetAttributeTable = get_table};
    IDirect3DDevice9Vtbl dvt = {.Release = release_device, .CreateIndexBuffer = create_ib};
    IDirect3DIndexBuffer9Vtbl ivt = {.Release = release_target, .Lock = lock_target, .Unlock = unlock_target};
    mesh.lpVtbl = &mvt;
    device.lpVtbl = &dvt;
    target.lpVtbl = &ivt;
    const DWORD opts = D3DXMESH_IB_MANAGED | D3DXMESH_IB_WRITEONLY;
    for (width = 2; width <= 4; width += 2) {
        high = width == 2 ? 4 : 65536;
        DWORD indices[] = {0, 1, high, 0, 1, 2, 2, 1, 3, high, high + 1, high + 2};
        for (DWORD i = 0; i < 12; i++)
            memcpy(input + 1 + i * width, &indices[i], width);
        BYTE result[26];
        memset(result, 0xcc, sizeof result);
        CHECK(fn_D3DXConvertMeshSubsetToStrips(&mesh, 7, opts, (void *)(result + 1), (void *)(result + 9),
                                               (void *)(result + 13), (void *)(result + 21)) == S_OK);
        IDirect3DIndexBuffer9 *ib;
        DWORD count, num;
        memcpy(&ib, result + 1, 8);
        memcpy(&count, result + 9, 4);
        memcpy(&buffer, result + 13, 8);
        memcpy(&num, result + 21, 4);
        CHECK(ib == &target && count == 7 && num == 2 && buffer && result[0] == 0xcc && result[25] == 0xcc);
        CHECK(buffer->lpVtbl->GetBufferSize(buffer) == num * 4);
        CHECK(buffer->lpVtbl->QueryInterface(buffer, &buffer_id, (void **)&view) == S_OK && view == buffer);
        CHECK(verify(count, num, buffer->lpVtbl->GetBufferPointer(buffer)));
        CHECK(view->lpVtbl->Release(view) == 1 && buffer->lpVtbl->Release(buffer) == 0);
        CHECK(ib->lpVtbl->Release(ib) == 0 && idle());
        CHECK(fn_D3DXConvertMeshSubsetToSingleStrip(&mesh, 7, opts, &ib, &count) == S_OK && ib == &target);
        DWORD triangles = count - 2;
        CHECK(verify(count, 1, &triangles));
        CHECK(ib->lpVtbl->Release(ib) == 0 && idle());
        count = 13;
        num = 17;
        ib = (void *)3;
        buffer = (void *)5;
        CHECK(fn_D3DXConvertMeshSubsetToSingleStrip(&mesh, 7, opts | D3DXMESH_32BIT, &ib, &count) ==
              D3DERR_INVALIDCALL);
        CHECK(fn_D3DXConvertMeshSubsetToSingleStrip(&mesh, 77, opts, &ib, &count) == D3DERR_INVALIDCALL);
        for (DWORD j = 0; j < 3; j++) {
            const DWORD failures[] = {11, 12, 27};
            fail_at = failures[j];
            CHECK(fn_D3DXConvertMeshSubsetToStrips(&mesh, 7, opts, &ib, &count, &buffer, &num) == E_FAIL);
            CHECK(ib == (void *)3 && count == 13 && buffer == (void *)5 && num == 17 && idle());
        }
        fail_at = 0;
    }
    CHECK(FreeLibrary(lib));
    puts("PASS d3dx9_mesh_strip");
    return 0;
}
