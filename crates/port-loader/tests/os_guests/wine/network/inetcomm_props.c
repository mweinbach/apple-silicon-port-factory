// MimeOLE headers, Internet dates and COM callbacks. The declarations are
// from mimeole.idl. This MinGW SDK supplies PROPVARIANT but not mimeole.h.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <objbase.h>
#include <propidl.h>
#include <stddef.h>

typedef HRESULT(WINAPI *create_fn)(IUnknown *, IUnknown **);
typedef HRESULT(WINAPI *seta_fn)(IUnknown *, LPCSTR, DWORD, LPCSTR);
typedef HRESULT(WINAPI *setw_fn)(IUnknown *, LPCSTR, DWORD, LPCWSTR);
typedef HRESULT(WINAPI *geta_fn)(IUnknown *, LPCSTR, DWORD, LPSTR *);
typedef HRESULT(WINAPI *getw_fn)(IUnknown *, LPCSTR, DWORD, LPWSTR *);
typedef HRESULT(WINAPI *setba_fn)(IUnknown *, HANDLE, LPCSTR, DWORD, LPCSTR);
typedef HRESULT(WINAPI *setbw_fn)(IUnknown *, HANDLE, LPCSTR, DWORD, LPCWSTR);
typedef HRESULT(WINAPI *getba_fn)(IUnknown *, HANDLE, LPCSTR, DWORD, LPSTR *);
typedef HRESULT(WINAPI *getbw_fn)(IUnknown *, HANDLE, LPCSTR, DWORD, LPWSTR *);
typedef HRESULT(WINAPI *parse_fn)(LPCSTR, FILETIME *);
typedef HRESULT(WINAPI *format_fn)(const FILETIME *, LPSTR, ULONG);
typedef HRESULT(STDMETHODCALLTYPE *append_fn)(IUnknown *, LPCSTR, DWORD, PROPVARIANT *);
#define LOAD(type, sym)                               \
    type p##sym = (void *)GetProcAddress(mime, #sym); \
    CHECK(p##sym)
#define ROOT_BODY ((HANDLE)(UINT_PTR) - 1)
#define SUBJECT ((LPCSTR)(UINT_PTR)5)
#define MIME_E_NOT_FOUND ((HRESULT)0x800cce05)
#define MIME_E_INVALID_HANDLE ((HRESULT)0x800cce09)
#define MIME_E_INVALID_INET_DATE ((HRESULT)0x800cce2d)
#define MIME_E_INVALID_HEADER_NAME ((HRESULT)0x800cce21)

_Static_assert(sizeof(PROPVARIANT) == 24, "Win64 PROPVARIANT size");
_Static_assert(offsetof(PROPVARIANT, pwszVal) == 8, "Win64 PROPVARIANT payload");

static void *foreign_slots[35];
static void **foreign_table = foreign_slots;
static volatile unsigned seen;
static HRESULT STDMETHODCALLTYPE guest_put(IUnknown *self, LPCSTR name, DWORD flags, PROPVARIANT *pv) {
    if ((void *)self != &foreign_table || name != SUBJECT || flags != 0x33445566 || pv->vt != VT_LPWSTR ||
        wcscmp(pv->pwszVal, L"stored"))
        return E_INVALIDARG;
    seen |= 1;
    return S_OK;
}
static HRESULT STDMETHODCALLTYPE guest_read(IUnknown *self, HANDLE body, LPCSTR name, DWORD flags,
                                            PROPVARIANT *pv) {
    if ((void *)self != &foreign_table || body != (HANDLE)(UINT_PTR)0x12345678 || strcmp(name, "Header") ||
        flags != 0x77994432 || pv->vt != VT_LPSTR || pv->pszVal)
        return E_INVALIDARG;
    seen |= 2;
    return E_ACCESSDENIED;
}

int main(void) {
    HMODULE mime = LoadLibraryA("inetcomm.dll");
    HMODULE ole = LoadLibraryA("ole32.dll");
    CHECK(mime && ole);
    __typeof__(&CoTaskMemFree) release = (void *)GetProcAddress(ole, "CoTaskMemFree");
    CHECK(release);
    LOAD(create_fn, MimeOleCreateMessage);
    LOAD(create_fn, MimeOleCreatePropertySet);
    LOAD(seta_fn, MimeOleSetPropA);
    LOAD(setw_fn, MimeOleSetPropW);
    LOAD(geta_fn, MimeOleGetPropA);
    LOAD(getw_fn, MimeOleGetPropW);
    LOAD(setba_fn, MimeOleSetBodyPropA);
    LOAD(setbw_fn, MimeOleSetBodyPropW);
    LOAD(getba_fn, MimeOleGetBodyPropA);
    LOAD(getbw_fn, MimeOleGetBodyPropW);
    LOAD(parse_fn, MimeOleInetDateToFileTime);
    LOAD(format_fn, MimeOleFileTimeToInetDate);

    IUnknown *set = NULL, *msg = NULL;
    CHECK(pMimeOleCreatePropertySet(NULL, &set) == S_OK && set);
    LPSTR val = NULL;
    LPWSTR wide = NULL;
    CHECK(pMimeOleGetPropA(set, "subject", 0, &val) == MIME_E_NOT_FOUND && !val);
    CHECK(pMimeOleSetPropW(set, SUBJECT, 0, L"before") == S_OK);
    CHECK(pMimeOleGetPropA(set, "SUBJECT", 2, &val) == S_OK && !strcmp(val, "Subject: before"));
    CHECK(pMimeOleSetPropA(set, "Subject", 0, "after") == S_OK);
    CHECK(pMimeOleGetPropW(set, SUBJECT, 0, &wide) == S_OK && !wcscmp(wide, L"after"));
    CHECK(pMimeOleSetPropA(set, "Bad:Name", 0, "data") == MIME_E_INVALID_HEADER_NAME);
    CHECK(!IUnknown_Release(set));
    CHECK(!strcmp(val, "Subject: before") && !wcscmp(wide, L"after"));
    release(val);
    release(wide);

    CHECK(pMimeOleCreateMessage(NULL, &msg) == S_OK && msg);
    CHECK(pMimeOleSetBodyPropA(msg, ROOT_BODY, "Subject", 0, "value") == S_OK);
    CHECK(pMimeOleGetBodyPropA(msg, (HANDLE)2, SUBJECT, 0, &val) == MIME_E_INVALID_HANDLE && !val);
    CHECK(pMimeOleGetBodyPropW(msg, ROOT_BODY, SUBJECT, 0, &wide) == S_OK);
    CHECK(!wcscmp(wide, L"value"));
    release(wide);
    CHECK(pMimeOleSetBodyPropW(msg, ROOT_BODY, SUBJECT, 0, L"new") == S_OK);
    CHECK(pMimeOleGetBodyPropA(msg, ROOT_BODY, "subject", 0, &val) == S_OK);
    CHECK(!strcmp(val, "new"));
    release(val);
    CHECK(!IUnknown_Release(msg));

    foreign_slots[12] = (void *)guest_put;
    foreign_slots[33] = (void *)guest_read;
    IUnknown *foreign = (IUnknown *)&foreign_table;
    CHECK(pMimeOleSetPropW(foreign, SUBJECT, 0x33445566, L"stored") == S_OK);
    CHECK(pMimeOleGetBodyPropA(foreign, (HANDLE)(UINT_PTR)0x12345678, "Header", 0x77994432, &val) ==
          E_ACCESSDENIED);
    CHECK(!val && seen == 3);

    BYTE raw[10];
    memset(raw, 0xc5, sizeof(raw));
    FILETIME *ft = (FILETIME *)(raw + 1);
    CHECK(pMimeOleInetDateToFileTime("29 Feb 1900 00:00 GMT", ft) == MIME_E_INVALID_INET_DATE);
    CHECK(raw[1] == 0xc5 && raw[8] == 0xc5);
    CHECK(pMimeOleInetDateToFileTime("31 Dec 69 15:59:59 PST", ft) == S_OK);
    CHECK(raw[0] == 0xc5 && raw[9] == 0xc5);
    char date[33];
    memset(date, 0xf2, sizeof(date));
    CHECK(pMimeOleFileTimeToInetDate(ft, date, 32) == S_OK);
    CHECK(!strcmp(date, "Wed, 31 Dec 1969 23:59:59 +0000") && (BYTE)date[32] == 0xf2);
    puts("PASS inetcomm_props");
    return 0;
}
