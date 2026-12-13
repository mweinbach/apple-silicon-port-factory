// IMLangCodePages, shared FontLink cache and real GDI coverage.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <objbase.h>
#include <mlang.h>

#define GDI(name)                                                       \
    __typeof__(&name) call_##name = (void *)GetProcAddress(gdi, #name); \
    CHECK(call_##name)

int main(void) {
    static const GUID multi = {0x275c23e2, 0x3747, 0x11d0, {0x9f, 0xea, 0, 0xaa, 0, 0x3f, 0x86, 0x46}};
    static const GUID factory = {1, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
    static const GUID link2 = {0xdccfc162, 0x2b38, 0x11d2, {0xb7, 0xec, 0, 0xc0, 0x4f, 0x8f, 0x5d, 0x9a}};
    static const WCHAR text[] = {L'd', 0x0436, 0xff90, 0x0160};
    HMODULE dll = LoadLibraryW(L"mlang.dll");
    HMODULE gdi = LoadLibraryW(L"gdi32.dll");
    CHECK(dll && gdi);
    GDI(CreateCompatibleDC);
    GDI(GetCurrentObject);
    GDI(SelectObject);
    GDI(GetGlyphIndicesW);
    GDI(DeleteDC);

    HRESULT(WINAPI * global_link)(IMLangFontLink **) = (void *)GetProcAddress(dll, "GetGlobalFontLinkObject");
    HRESULT(WINAPI * get_class)(REFCLSID, REFIID, void **) = (void *)GetProcAddress(dll, "DllGetClassObject");
    IMLangFontLink *first = NULL;
    IMLangFontLink2 *second = NULL;
    IClassFactory *cf = NULL;
    CHECK(global_link && global_link(NULL) == E_INVALIDARG);
    CHECK(global_link(&first) == S_OK && first);
    CHECK(get_class && get_class(&multi, &factory, (void **)&cf) == S_OK && cf);
    CHECK(IClassFactory_CreateInstance(cf, NULL, &link2, (void **)&second) == S_OK && second);
    IClassFactory_Release(cf);
    DWORD mask = 0;
    LONG consumed = 0;
    CHECK(IMLangFontLink_GetCharCodePages(first, 0x0160, &mask) == S_OK && mask == 0x93);
    CHECK(IMLangFontLink_GetCharCodePages(first, 0xd800, &mask) == S_OK && !mask);
    CHECK(IMLangFontLink2_GetStrCodePages(second, text, 4, 0, &mask, &consumed) == S_OK);
    CHECK(mask == FS_JISJAPAN && consumed == 3);
    CHECK(IMLangFontLink2_GetStrCodePages(second, text, 4, FS_CYRILLIC, &mask, &consumed) == S_OK);
    CHECK(mask == (FS_CYRILLIC | FS_JISJAPAN | FS_CHINESESIMP | FS_WANSUNG) && consumed == 2);

    HDC dc = call_CreateCompatibleDC(NULL);
    CHECK(dc);
    HFONT source = call_GetCurrentObject(dc, OBJ_FONT), mapped = NULL, same = NULL;
    CHECK(source);
    CHECK(IMLangFontLink_MapFont(first, dc, FS_LATIN1, source, &mapped) == S_OK && mapped);
    CHECK(mapped != source);
    CHECK(IMLangFontLink2_MapFont(second, dc, FS_LATIN1, 0, &same) == S_OK && same == mapped);
    CHECK(IMLangFontLink2_GetFontCodePages(second, dc, mapped, &mask) == S_OK && (mask & FS_LATIN1));
    CHECK(call_GetCurrentObject(dc, OBJ_FONT) == source);
    CHECK(IMLangFontLink2_ReleaseFont(second, mapped) == S_OK);
    CHECK(IMLangFontLink_ReleaseFont(first, mapped) == E_FAIL);
    CHECK(IMLangFontLink_ReleaseFont(first, source) == E_FAIL);

    CHECK(IMLangFontLink2_MapFont(second, dc, 0, L'A', &mapped) == S_OK && mapped);
    CHECK(call_SelectObject(dc, mapped) == source);
    WORD glyph = 0;
    CHECK(call_GetGlyphIndicesW(dc, L"A", 1, &glyph, 1) == 1 && glyph && glyph != 0xffff);
    UINT count = 0;
    CHECK(IMLangFontLink2_GetFontUnicodeRanges(second, dc, &count, NULL) == S_OK && count);
    UNICODERANGE ranges[2] = {{0, 0}, {0xffff, 0xffff}};
    count = 1;
    CHECK(IMLangFontLink2_GetFontUnicodeRanges(second, dc, &count, ranges) == S_OK && count == 1);
    CHECK(ranges[0].wcFrom <= ranges[0].wcTo);
    CHECK(ranges[1].wcFrom == 0xffff && ranges[1].wcTo == 0xffff);
    CHECK(call_SelectObject(dc, source) == mapped);
    CHECK(IMLangFontLink_ResetFontMapping(first) == S_OK);
    CHECK(IMLangFontLink2_ReleaseFont(second, mapped) == E_FAIL);
    CHECK(call_DeleteDC(dc));
    IMLangFontLink2_Release(second);
    IMLangFontLink_Release(first);
    puts("PASS icu_mlang_font");
    return 0;
}
