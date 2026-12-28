// Microsoft Learn IMimeInternational and RFC1522INFO. Caller owns converted
// buffers and receives dirty-state changes only for the selected message.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <objbase.h>
#include <ocidl.h>
#include <propidl.h>
#include <stddef.h>

typedef struct {
    BOOL allowed, used, allow8;
    HANDLE charset;
} encoding_info;
_Static_assert(sizeof(encoding_info) == 24, "Win64 RFC1522INFO");
_Static_assert(offsetof(encoding_info, charset) == 16, "charset offset");
typedef HRESULT(WINAPI *find_fn)(LPCSTR, HANDLE *);
typedef HRESULT(WINAPI *encode_fn)(HANDLE, const PROPVARIANT *, LPSTR *, encoding_info *);
typedef HRESULT(WINAPI *decode_fn)(HANDLE, LPCSTR, PROPVARIANT *, encoding_info *);
typedef HRESULT(WINAPI *create_fn)(IUnknown *, IPersistStreamInit **);
typedef HRESULT(WINAPI *clear_fn)(IPersistStreamInit *);
typedef HRESULT(WINAPI *set_fn)(IPersistStreamInit *, HANDLE, LPCSTR, DWORD, LPCSTR);
#define LOAD(type, sym)                               \
    type p##sym = (void *)GetProcAddress(mime, #sym); \
    CHECK(p##sym)

int main(void) {
    HMODULE mime = LoadLibraryA("inetcomm.dll");
    HMODULE ole = LoadLibraryA("ole32.dll");
    CHECK(mime && ole);
    __typeof__(&CoTaskMemFree) release = (void *)GetProcAddress(ole, "CoTaskMemFree");
    CHECK(release);
    LOAD(find_fn, MimeOleFindCharset);
    LOAD(encode_fn, MimeOleEncodeHeader);
    LOAD(decode_fn, MimeOleDecodeHeader);
    LOAD(create_fn, MimeOleCreateMessage);
    LOAD(clear_fn, MimeOleClearDirtyTree);
    LOAD(set_fn, MimeOleSetBodyPropA);
    HANDLE utf8, latin;
    CHECK(!pMimeOleFindCharset("UTF-8", &utf8) && utf8);
    CHECK(!pMimeOleFindCharset("latin1", &latin) && latin != utf8);
    PROPVARIANT source = {0}, dest = {0};
    source.vt = VT_LPWSTR;
    source.pwszVal = L"caf\x00e9";
    dest.vt = VT_LPWSTR;
    encoding_info info = {FALSE, FALSE, TRUE, NULL};
    LPSTR encoded = NULL;
    CHECK(!pMimeOleEncodeHeader(utf8, &source, &encoded, &info));
    CHECK(info.used && encoded && !strcmp(encoded, "=?utf-8?B?Y2Fmw6k=?="));
    CHECK(!pMimeOleDecodeHeader(NULL, encoded, &dest, &info));
    CHECK(info.used && info.charset == utf8 && !wcscmp(dest.pwszVal, source.pwszVal));
    release(dest.pwszVal);
    release(encoded);
    dest.pwszVal = NULL;
    CHECK(!pMimeOleDecodeHeader(NULL, "=?ISO-8859-1?Q?caf=E9_?=\r\n =?UTF-8?B?4piD?=", &dest, &info));
    CHECK(info.used && info.charset == latin && !wcscmp(dest.pwszVal, L"caf\x00e9 \x2603"));
    release(dest.pwszVal);
    dest.pwszVal = NULL;
    CHECK(pMimeOleDecodeHeader(NULL, "=?UTF-8?Q?bad=00text?=", &dest, &info) == E_INVALIDARG);
    CHECK(!dest.pwszVal);
    CHECK(!pMimeOleEncodeHeader(latin, &source, &encoded, &info));
    CHECK(!info.used && !memcmp(encoded, "caf\xe9", 5));
    release(encoded);

    IPersistStreamInit *msg = NULL;
    CHECK(!pMimeOleCreateMessage(NULL, &msg) && msg);
    CHECK(IPersistStreamInit_IsDirty(msg) == S_FALSE);
    CHECK(!pMimeOleSetBodyPropA(msg, (HANDLE)(UINT_PTR)-1, "Subject", 1, "=?utf-8?B?Y2Fmw6k=?="));
    CHECK(IPersistStreamInit_IsDirty(msg) == S_OK);
    CHECK(pMimeOleClearDirtyTree(NULL) == E_INVALIDARG);
    CHECK(!pMimeOleClearDirtyTree(msg));
    CHECK(IPersistStreamInit_IsDirty(msg) == S_FALSE);
    CHECK(!IPersistStreamInit_Release(msg));
    puts("PASS inetcomm_headers");
    return 0;
}
