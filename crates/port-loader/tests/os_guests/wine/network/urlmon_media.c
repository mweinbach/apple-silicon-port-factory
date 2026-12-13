// Offline MIME-to-format and bind-context class lookup. No activation,
// external navigation, global registry writes or clipboard data access.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <urlmon.h>

#define BIND(mod, sym)                                           \
    __typeof__(&sym) p##sym = (void *)GetProcAddress(mod, #sym); \
    CHECK(p##sym)

int main(void) {
    HMODULE url = LoadLibraryW(L"urlmon.dll"), ole = LoadLibraryW(L"ole32.dll");
    CHECK(url && ole);
    BIND(url, RegisterMediaTypes);
    BIND(url, FindMediaType);
    BIND(url, RegisterMediaTypeClass);
    BIND(url, FindMediaTypeClass);
    BIND(url, GetClassFileOrMime);
    BIND(url, CreateAsyncBindCtxEx);
    BIND(ole, CreateBindCtx);
    const char *names[] = {"application/x-urlmon-test", "text/plain"};
    BYTE storage[6] = {0xac, 1, 2, 3, 4, 0xbd};
    CHECK(sizeof(CLIPFORMAT) == 2);
    CHECK(pRegisterMediaTypes(0, names, (CLIPFORMAT *)(storage + 1)) == E_INVALIDARG);
    CHECK(pRegisterMediaTypes(2, names, (CLIPFORMAT *)(storage + 1)) == S_OK);
    CHECK(storage[0] == 0xac && storage[5] == 0xbd);
    CLIPFORMAT first, second, found;
    memcpy(&first, storage + 1, 2);
    memcpy(&second, storage + 3, 2);
    CHECK(first >= 0xc000 && second >= 0xc000 && first != second);
    CHECK(pFindMediaType("APPLICATION/X-URLMON-TEST", &found) == S_OK && found == first);
    CHECK(pFindMediaType("text/plain", &found) == S_OK && found == second);

    IBindCtx *base = NULL, *wrapper = NULL, *unrelated = NULL;
    CHECK(pCreateBindCtx(0, &base) == S_OK && base);
    CHECK(pCreateBindCtx(0, &unrelated) == S_OK && unrelated);
    CHECK(pCreateAsyncBindCtxEx(base, 0, NULL, NULL, &wrapper, 0) == S_OK && wrapper);
    CLSID ids[] = {{0x12345678, 0x5314, 0x4056, {0x8a, 0xb0, 2, 3, 4, 5, 6, 7}},
                   {0x24681357, 0x0b10, 0x4078, {0xb1, 0x20, 3, 4, 5, 6, 7, 8}}};
    BYTE raw[18];
    memset(raw, 0x73, sizeof(raw));
    CLSID *out = (CLSID *)(raw + 1);
    CHECK(pRegisterMediaTypeClass(wrapper, 2, names, ids, 1) == E_INVALIDARG);
    CHECK(pRegisterMediaTypeClass(wrapper, 2, names, ids, 0) == S_OK);
    CHECK(pFindMediaTypeClass(unrelated, names[0], out, 0) == REGDB_E_CLASSNOTREG);
    CHECK(raw[1] == 0x73 && raw[16] == 0x73);
    CHECK(pFindMediaTypeClass(base, names[0], out, 0) == S_OK && !memcmp(out, ids, 16));
    CHECK(pGetClassFileOrMime(base, NULL, NULL, 0, L"application/x-urlmon-test", 0, out) == S_OK);
    CHECK(!memcmp(out, ids, 16));
    CHECK(pGetClassFileOrMime(wrapper, L"file:///C:/data.txt", NULL, 0, NULL, 0, out) == S_OK);
    CHECK(!memcmp(out, ids + 1, 16));
    BYTE cfb[] = {0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1};
    CHECK(pGetClassFileOrMime(wrapper, NULL, cfb, sizeof(cfb), NULL, 0, out) == E_NOTIMPL);
    CHECK(raw[0] == 0x73 && raw[17] == 0x73);
    CHECK(!IBindCtx_Release(wrapper) && !IBindCtx_Release(base) && !IBindCtx_Release(unrelated));
    CHECK(FreeLibrary(ole) && FreeLibrary(url));
    puts("PASS urlmon_media");
    return 0;
}
