// Typed caller-owned property streams, including the PMemoryAllocator this pointer.
#undef _WIN32_WINNT
#include "check.h"
#include <propidl.h>
#include <oleauto.h>

typedef struct Pool Pool;
typedef struct {
    void *(WINAPI *allocate)(Pool *, ULONG);
    void(WINAPI *release)(Pool *, void *);
} PoolMethods;
struct Pool {
    const PoolMethods *methods;
    ULONG calls;
};
typedef BOOLEAN(WINAPI *Decode)(const BYTE *, USHORT, PROPVARIANT *, Pool *);
typedef BYTE *(WINAPI *Encode)(const PROPVARIANT *, USHORT, BYTE *, ULONG *, PROPID, BOOLEAN, ULONG *);
static __typeof__(&CoTaskMemAlloc) task_alloc;
static __typeof__(&CoTaskMemFree) task_free;
static void *WINAPI allocate(Pool *pool, ULONG size) {
    ++pool->calls;
    return task_alloc(size);
}
static void WINAPI release(Pool *pool, void *block) {
    --pool->calls;
    task_free(block);
}
static const PoolMethods methods = {allocate, release};

int main(void) {
    HMODULE ole = LoadLibraryA("ole32.dll");
    CHECK(ole);
    Decode decode = (Decode)GetProcAddress(ole, "StgConvertPropertyToVariant");
    Encode encode = (Encode)GetProcAddress(ole, "StgConvertVariantToProperty");
    __typeof__(&PropVariantClear) clear = (void *)GetProcAddress(ole, "PropVariantClear");
    task_alloc = (void *)GetProcAddress(ole, "CoTaskMemAlloc");
    task_free = (void *)GetProcAddress(ole, "CoTaskMemFree");
    CHECK(decode && encode && clear && task_alloc && task_free);
    Pool pool = {&methods, 0};
    BYTE odd[26] = {0xaa};
    odd[25] = 0xdd;
    PROPVARIANT *out = (PROPVARIANT *)(odd + 1);
    const DWORD values[] = {VT_VECTOR | VT_VARIANT, 2, VT_I4, 23, VT_VECTOR | VT_LPWSTR, 2, 2, 0x61, 2, 0x62};
    CHECK(decode((const BYTE *)values, 1200, out, &pool) == FALSE);
    CHECK(pool.calls == 4 && odd[0] == 0xaa && odd[25] == 0xdd);
    PROPVARIANT pv;
    memcpy(&pv, out, sizeof(pv));
    CHECK(pv.vt == (VT_VECTOR | VT_VARIANT) && pv.capropvar.cElems == 2);
    CHECK(pv.capropvar.pElems[0].vt == VT_I4 && pv.capropvar.pElems[0].lVal == 23);
    PROPVARIANT *strings = &pv.capropvar.pElems[1];
    CHECK(strings->vt == (VT_VECTOR | VT_LPWSTR) && strings->calpwstr.cElems == 2);
    CHECK(!wcscmp(strings->calpwstr.pElems[0], L"a") && !wcscmp(strings->calpwstr.pElems[1], L"b"));
    BYTE bytes[42];
    memset(bytes, 0xee, sizeof(bytes));
    ULONG len = 0, indirect = 7;
    CHECK(!encode(out, 1200, NULL, &len, 12, FALSE, &indirect) && len == sizeof(values));
    len = 8;
    CHECK(!encode(out, 1200, bytes + 1, &len, 12, FALSE, &indirect) && len == sizeof(values) &&
          bytes[1] == 0xee);
    CHECK(encode(out, 1200, bytes + 1, &len, 12, FALSE, &indirect) == bytes + 1);
    CHECK(!memcmp(bytes + 1, values, len) && bytes[0] == 0xee && bytes[41] == 0xee && indirect == 7);
    CHECK(clear(out) == S_OK);

    const BYTE utf8[16] = {VT_BSTR, 0, 0, 0, 6, 0, 0, 0, 'a', 0, 0xc3, 0xa9, 'z', 0, 0, 0};
    CHECK(!decode(utf8, CP_UTF8, out, &pool));
    memcpy(&pv, out, sizeof(pv));
    CHECK(pv.vt == VT_BSTR && pv.bstrVal && pv.bstrVal[0] == L'a' && !pv.bstrVal[1]);
    CHECK(pv.bstrVal[2] == 0xe9 && pv.bstrVal[3] == L'z' && !pv.bstrVal[4]);
    CHECK(encode(out, CP_UTF8, bytes + 1, &len, 0, FALSE, NULL) == bytes + 1 && len == 16 &&
          !memcmp(bytes + 1, utf8, 16));
    CHECK(clear(out) == S_OK);
    puts("PASS ole_property");
    return 0;
}
