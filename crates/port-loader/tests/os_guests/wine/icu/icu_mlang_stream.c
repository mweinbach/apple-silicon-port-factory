// Win64 IMultiLanguage3 with a guest-owned, deliberately short IStream.
// The nine-argument call also checks the special-character pointer slot.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <objbase.h>
#include <mlang.h>

typedef struct {
    IStream stream;
    ULONG len, pos;
    BYTE data[96];
    HRESULT failure;
} TestStream;

static HRESULT WINAPI stream_read(IStream *iface, void *dest, ULONG requested, ULONG *actual) {
    TestStream *s = (TestStream *)iface;
    ULONG n = min(min(s->len - s->pos, requested), 3);
    memcpy(dest, s->data + s->pos, n);
    s->pos += n;
    *actual = n;
    if (FAILED(s->failure))
        return s->failure;
    return s->pos == s->len ? S_FALSE : S_OK;
}

static HRESULT WINAPI stream_seek(IStream *iface, LARGE_INTEGER offset, DWORD origin,
                                  ULARGE_INTEGER *result) {
    TestStream *s = (TestStream *)iface;
    if (origin == STREAM_SEEK_SET && offset.QuadPart >= 0 && offset.QuadPart <= s->len)
        s->pos = (ULONG)offset.QuadPart;
    else if (origin != STREAM_SEEK_CUR || offset.QuadPart != 0)
        return E_INVALIDARG;
    if (result)
        result->QuadPart = s->pos;
    return S_OK;
}

static HRESULT WINAPI stream_stat(IStream *iface, STATSTG *st, DWORD flag) {
    if (flag != STATFLAG_NONAME)
        return E_INVALIDARG;
    memset(st, 0, sizeof(*st));
    st->cbSize.QuadPart = ((TestStream *)iface)->len;
    return S_OK;
}

static HRESULT WINAPI stream_write(IStream *iface, const void *buf, ULONG len, ULONG *actual) {
    TestStream *s = (TestStream *)iface;
    if (FAILED(s->failure))
        return s->failure;
    ULONG n = min(len, 2);
    if (s->len + n > sizeof(s->data))
        return STG_E_MEDIUMFULL;
    memcpy(s->data + s->len, buf, n);
    s->len += n;
    *actual = n;
    return S_OK;
}

static IStreamVtbl vt = {
    .Read = stream_read,
    .Seek = stream_seek,
    .Write = stream_write,
    .Stat = stream_stat,
};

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

    UINT choices[] = {20127, 1252, 65001};
    UINT pages[4] = {0}, count = 4;
    DWORD flags = MLDETECTF_PRESERVE_ORDER | MLDETECTF_PREFERRED_ONLY;
    CHECK(IMultiLanguage3_DetectOutboundCodePage(ml, flags, L"A\u00e9", 2, choices, 3, pages, &count, NULL) ==
          S_OK);
    CHECK(count == 2 && pages[0] == 1252 && pages[1] == 65001 && !pages[2]);
    count = 4;
    CHECK(IMultiLanguage3_DetectOutboundCodePage(ml, flags | MLDETECTF_FILTER_SPECIALCHAR, L"A\u00e9", 2,
                                                 choices, 3, pages, &count, L"\u00e9") == S_OK);
    CHECK(count == 3 && pages[0] == 20127 && pages[1] == 1252 && pages[2] == 65001);

    TestStream src = {.stream = {&vt}, .len = 8, .pos = 2, .data = {1, 2, 0xfe, 0xff, 0, 65, 0, 66}};
    count = 1;
    CHECK(IMultiLanguage3_DetectOutboundCodePageInIStream(ml, flags, &src.stream, choices, 3, pages, &count,
                                                          NULL) == S_OK);
    CHECK(count == 1 && pages[0] == 20127 && src.pos == 2);
    src.failure = STG_E_READFAULT;
    CHECK(IMultiLanguage3_DetectOutboundCodePageInIStream(ml, flags, &src.stream, choices, 3, pages, &count,
                                                          NULL) == STG_E_READFAULT);
    CHECK(src.pos == 2);
    TestStream input = {.stream = {&vt}, .len = 7, .data = {0xef, 0xbb, 0xbf, 'A', 0xe6, 0x97, 0xa5}};
    TestStream output = {.stream = {&vt}};
    DetectEncodingInfo info[3];
    int scores = 3;
    CHECK(IMultiLanguage3_DetectCodepageInIStream(ml, 0, 0, &input.stream, info, &scores) == S_OK);
    CHECK(scores >= 1 && info[0].nCodePage == 65001 && input.pos == 0);
    input.pos = 3;
    CHECK(IMultiLanguage3_ConvertStringInIStream(ml, NULL, 0, NULL, 65001, 50220, &input.stream,
                                                 &output.stream) == S_OK);
    CHECK(output.len == 9 && !memcmp(output.data, "A\x1b$BF|\x1b(B", 9));
    CHECK(input.pos == 7);
    input.pos = 3;
    output.failure = STG_E_MEDIUMFULL;
    CHECK(IMultiLanguage3_ConvertStringInIStream(ml, NULL, 0, NULL, 65001, 51932, &input.stream,
                                                 &output.stream) == STG_E_MEDIUMFULL);
    IMultiLanguage3_Release(ml);
    puts("PASS icu_mlang_stream");
    return 0;
}
