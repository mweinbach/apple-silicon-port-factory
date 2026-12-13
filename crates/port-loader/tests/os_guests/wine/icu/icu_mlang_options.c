// Extended MLang conversion, including the ninth Win64 argument.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <objbase.h>
#include <mlang.h>

int main(void) {
    static const GUID multi = {0x275c23e2, 0x3747, 0x11d0, {0x9f, 0xea, 0, 0xaa, 0, 0x3f, 0x86, 0x46}};
    static const GUID factory = {1, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
    static const GUID lang3 = {0x4e5868ab, 0xb157, 0x4623, {0x9a, 0xcc, 0x6a, 0x1d, 0x9c, 0xae, 0xbe, 0x04}};
    HMODULE dll = LoadLibraryW(L"mlang.dll");
    CHECK(dll);
    HRESULT(WINAPI * get_class)(REFCLSID, REFIID, void **) = (void *)GetProcAddress(dll, "DllGetClassObject");
    IClassFactory *cf = NULL;
    IMultiLanguage3 *ml = NULL;
    CHECK(get_class && get_class(&multi, &factory, (void **)&cf) == S_OK && cf);
    CHECK(IClassFactory_CreateInstance(cf, NULL, &lang3, (void **)&ml) == S_OK && ml);
    IClassFactory_Release(cf);

    char bytes[128];
    UINT n = 4, cap = sizeof(bytes);
    CHECK(IMultiLanguage3_ConvertStringFromUnicodeEx(ml, NULL, 1252, L"x\u96ea\U0001f642", &n, bytes, &cap,
                                                     MLCONVCHARF_USEDEFCHAR, L"[?]") == S_OK);
    CHECK(n == 4 && cap == 7 && !memcmp(bytes, "x[?][?]", 7));
    cap = sizeof(bytes);
    CHECK(IMultiLanguage3_ConvertStringFromUnicodeEx(ml, NULL, 20127, L"\u00e9\u20ac\U0001f642", &n, bytes,
                                                     &cap, MLCONVCHARF_NAME_ENTITIZE, NULL) == S_OK);
    static const char named[] = "&eacute;&euro;&#128578;";
    CHECK(n == 4 && cap == sizeof(named) - 1 && !memcmp(bytes, named, cap));

    IMLangConvertCharset *cc = NULL;
    CHECK(IMultiLanguage3_CreateConvertCharset(ml, 0, 65001, 0, &cc) == S_FALSE && cc);
    CHECK(IMLangConvertCharset_Initialize(cc, 932, 1200, MLCONVCHARF_DETECTJPN) == S_OK);
    n = 8;
    cap = 2;
    WCHAR dst[2] = {0, 0xcccc};
    CHECK(IMLangConvertCharset_DoConversionToUnicode(cc, "\x1b$BF|\x1b(B", &n, dst, &cap) == S_OK);
    CHECK(n == 8 && cap == 1 && dst[0] == 0x65e5 && dst[1] == 0xcccc);
    DWORD prop = 0;
    UINT source = 0;
    CHECK(IMLangConvertCharset_GetProperty(cc, &prop) == S_OK && (prop & MLCONVCHARF_AUTODETECT));
    CHECK(IMLangConvertCharset_GetSourceCodePage(cc, &source) == S_OK && source == 50220);
    IMLangConvertCharset_Release(cc);

    // Ask the same runtime to convert a complete phrase to Shift-JIS and
    // then independently detect its code page and primary language.
    WCHAR phrase[] =
        L"\u30ab\u30bf\u30ab\u30ca\u5f01\u5f53\u3067\u4e00\u7dd2\u306b\u98df\u3079\u307e\u3057\u305f\u3002";
    n = sizeof(phrase) / sizeof(*phrase) - 1;
    cap = sizeof(bytes);
    CHECK(IMultiLanguage3_ConvertStringFromUnicode(ml, NULL, 932, phrase, &n, bytes, &cap) == S_OK);
    CHECK(cap == 32);
    memcpy(bytes + 32, bytes, 32);
    memcpy(bytes + 64, bytes, 64);
    DetectEncodingInfo info;
    int scores = 1, size = sizeof(bytes);
    CHECK(IMultiLanguage3_DetectInputCodepage(ml, MLDETECTCP_DBCS, 932, bytes, &size, &info, &scores) ==
          S_OK);
    CHECK(scores == 1 && info.nLangID == 0x11 && info.nCodePage == 932);
    CHECK(info.nDocPercent == 100 && info.nConfidence > 0);
    IMultiLanguage3_Release(ml);
    puts("PASS icu_mlang_options");
    return 0;
}
