// Check export and IPropertyDescription canonicalization on owned, unaligned values.
#undef _WIN32_WINNT
#include "check.h"
#define BIND(module, ret, name, ...)                                        \
    ret(WINAPI *name)(__VA_ARGS__) = (void *)GetProcAddress(module, #name); \
    CHECK(name != NULL)
typedef struct iface {
    void **v;
} iface;
typedef struct value {
    WORD vt, reserved[3];
    UINT64 bits, extra;
} value;
typedef struct key {
    GUID fmtid;
    ULONG pid;
} key;
typedef HRESULT(WINAPI *canonical_t)(iface *, void *);
typedef ULONG(WINAPI *release_t)(iface *);
int main(void) {
    HMODULE props = LoadLibraryW(L"propsys.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(props && ole && sizeof(value) == 24 && sizeof(key) == 20);
    BIND(ole, void *, CoTaskMemAlloc, SIZE_T);
    BIND(ole, HRESULT, PropVariantClear, void *);
    BIND(props, HRESULT, PSGetPropertyDescriptionByName, const WCHAR *, const GUID *, iface **);
    BIND(props, HRESULT, PSGetPropertyKeyFromName, const WCHAR *, key *);
    BIND(props, HRESULT, PSCoerceToCanonicalValue, const key *, void *);
    const GUID desc_id = {0x6f79d558, 0x3e96, 0x4549, {0xa1, 0xd1, 0x7d, 0x75, 0xd2, 0x28, 0x88, 0x14}};
    iface *desc = NULL;
    key words = {0}, size = {0};
    CHECK(PSGetPropertyDescriptionByName(L"System.Keywords", &desc_id, &desc) == S_OK && desc);
    CHECK(PSGetPropertyKeyFromName(L"System.Keywords", &words) == S_OK && words.pid == 5);
    CHECK(PSGetPropertyKeyFromName(L"System.Size", &size) == S_OK && size.pid == 12);
    const WCHAR text[] = L" one; two;   ; one ";
    WCHAR *input = CoTaskMemAlloc(sizeof text);
    CHECK(input);
    memcpy(input, text, sizeof text);
    value pv = {31, {0}, (UINT_PTR)input, 0};
    BYTE storage[26];
    memset(storage, 0xA5, sizeof storage);
    void *p = storage + 1;
    memcpy(p, &pv, sizeof pv);
    CHECK(((canonical_t)desc->v[23])(desc, p) == S_FALSE && !memcmp(p, &pv, sizeof pv));
    CHECK(PSCoerceToCanonicalValue(&words, p) == S_OK);
    memcpy(&pv, p, sizeof pv);
    CHECK(pv.vt == 0x101f && (ULONG)pv.bits == 2 && pv.extra);
    WCHAR **items = (WCHAR **)(UINT_PTR)pv.extra;
    CHECK(items[0] && !wcscmp(items[0], L"one") && items[1] && !wcscmp(items[1], L"two"));
    CHECK(((canonical_t)desc->v[23])(desc, p) == S_OK);
    CHECK(PropVariantClear(p) == S_OK);
    pv.vt = 1;
    pv.bits = pv.extra = 0;
    memcpy(p, &pv, sizeof pv);
    CHECK(((canonical_t)desc->v[21])(desc, p) == S_OK);
    memcpy(&pv, p, sizeof pv);
    CHECK(pv.vt == 0 && ((release_t)desc->v[2])(desc) == 0);
    const WCHAR invalid[] = L"bad-number";
    input = CoTaskMemAlloc(sizeof invalid);
    CHECK(input);
    memcpy(input, invalid, sizeof invalid);
    pv.vt = 31;
    pv.bits = (UINT_PTR)input;
    memcpy(p, &pv, sizeof pv);
    CHECK(FAILED(PSCoerceToCanonicalValue(&size, p)));
    memcpy(&pv, p, sizeof pv);
    CHECK(pv.vt == 0 && storage[0] == 0xA5 && storage[25] == 0xA5);
    CHECK(FreeLibrary(props) && FreeLibrary(ole));
    puts("propsys canonical coercion guest OK");
    puts("PASS propsys_canonical");
    return 0;
}
