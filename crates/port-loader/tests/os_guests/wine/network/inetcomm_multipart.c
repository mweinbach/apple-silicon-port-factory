// Offline, immutable IMimeMessageTree and IMimeBody. Includes Win64 argument
// widths and object ownership after a successful or failed message reload.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <objbase.h>
#include <stddef.h>
typedef struct {
    DWORD marker, header, body, end;
} offsets;
typedef struct {
    DWORD mask;
    HANDLE charset;
    DWORD encoding, row, flags, id, count;
    WORD default_type, current_type;
} prop_info;
_Static_assert(sizeof(prop_info) == 40 && offsetof(prop_info, current_type) == 38, "MIMEPROPINFO");
typedef HRESULT(WINAPI *create_fn)(IUnknown *, IPersistStream **);
typedef HRESULT(WINAPI *stream_fn)(IStream **);
typedef HRESULT(WINAPI *get_fn)(IPersistStream *, HANDLE, LPCSTR, DWORD, LPSTR *);
typedef HRESULT(WINAPI *set_fn)(IPersistStream *, HANDLE, LPCSTR, DWORD, LPCSTR);
typedef HRESULT(STDMETHODCALLTYPE *bind_fn)(IPersistStream *, HANDLE, REFIID, IUnknown **);
typedef HRESULT(STDMETHODCALLTYPE *body_fn)(IPersistStream *, DWORD, HANDLE, HANDLE *);
typedef HRESULT(STDMETHODCALLTYPE *count_fn)(IPersistStream *, HANDLE, BYTE, ULONG *);
typedef HRESULT(STDMETHODCALLTYPE *offset_fn)(IPersistStream *, HANDLE, offsets *);
typedef HRESULT(STDMETHODCALLTYPE *text_fn)(IPersistStream *, DWORD, DWORD, IStream **, HANDLE *);
typedef HRESULT(STDMETHODCALLTYPE *list_fn)(IPersistStream *, ULONG *, HANDLE **);
typedef HRESULT(STDMETHODCALLTYPE *info_fn)(IUnknown *, LPCSTR, prop_info *);
typedef HRESULT(STDMETHODCALLTYPE *data_fn)(IUnknown *, DWORD, IStream **);
#define METHOD(obj, slot, type) ((type)(*(void ***)(obj))[slot])
#define LOAD(type, sym)                               \
    type p##sym = (void *)GetProcAddress(mime, #sym); \
    CHECK(p##sym)
#define ROOT ((HANDLE)(UINT_PTR) - 1)
#define MISMATCH ((HRESULT)0x800cce04)
#define BAD_HANDLE ((HRESULT)0x800cce09)
#define ID(n) ((LPCSTR)(UINT_PTR)(n))
static const GUID iid = {0xc558834c, 0x7f86, 0x11d0, {0x82, 0x52, 0, 0xc0, 0x4f, 0xd8, 0x5a, 0xb4}};
static const char wire[] = "MIME-Version: 1.0\r\nContent-Type: multipart/mixed;\r\n boundary=\"x:1\"\r\n\r\n"
                           "preamble\r\n--x:1\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nfirst\r\n"
                           "--x:1\r\nContent-Type: application/octet-stream\r\nContent-Disposition: "
                           "attachment; filename=\"a;b.dat\"\r\n"
                           "Content-Transfer-Encoding: base64\r\n\r\nAAEC\r\n--x:1--\r\nepilogue";
static const char bad[] = "Content-Type: multipart/mixed; boundary=x\r\n\r\n--x\r\n\r\nmissing terminator";
static const char simple[] = "Subject: fresh\r\n\r\n";
int main(void) {
    HMODULE mime = LoadLibraryA("inetcomm.dll"), ole = LoadLibraryA("ole32.dll");
    CHECK(mime && ole);
    LOAD(create_fn, MimeOleCreateMessage);
    LOAD(stream_fn, MimeOleCreateByteStream);
    LOAD(get_fn, MimeOleGetBodyPropA);
    LOAD(set_fn, MimeOleSetBodyPropA);
    void(WINAPI * release)(void *) = (void *)GetProcAddress(ole, "CoTaskMemFree");
    CHECK(release);
    IPersistStream *m = NULL;
    CHECK(!pMimeOleCreateMessage(NULL, &m) && m);
    CHECK(pMimeOleCreateByteStream(NULL) == E_INVALIDARG);
    IStream *s = NULL;
    CHECK(!pMimeOleCreateByteStream(&s) && s);
    LARGE_INTEGER zero = {0};
    ULONG n = 0;
    CHECK(!IStream_Write(s, wire, sizeof(wire) - 1, &n) && n == sizeof(wire) - 1);
    CHECK(!IStream_Seek(s, zero, STREAM_SEEK_SET, NULL));
    CHECK(!IPersistStream_Load(m, s));
    CHECK(!IStream_Release(s));
    CHECK(!METHOD(m, 22, count_fn)(m, ROOT, 1, &n) && n == 3);
    HANDLE one = NULL, two = NULL, parent = NULL;
    CHECK(!METHOD(m, 19, body_fn)(m, 2, ROOT, &one) && one);
    CHECK(!METHOD(m, 19, body_fn)(m, 4, one, &two) && two && two != one);
    CHECK(!METHOD(m, 19, body_fn)(m, 1, two, &parent) && parent);
    HANDLE *list = NULL;
    CHECK(!METHOD(m, 48, list_fn)(m, &n, &list) && n == 2 && list);
    CHECK(list[0] == one && list[1] == two);
    release(list);
    LPSTR value = NULL;
    CHECK(!pMimeOleGetBodyPropA(m, parent, "att:pri-content-type", 0, &value) && !strcmp(value, "multipart"));
    release(value);
    CHECK(!pMimeOleGetBodyPropA(m, two, ID(41), 0, &value) && !strcmp(value, "a;b.dat"));
    release(value);
    CHECK(pMimeOleSetBodyPropA(m, two, "X-Field", 0, "edit") == STG_E_ACCESSDENIED);
    CHECK(IPersistStream_IsDirty(m) == S_FALSE);
    IUnknown *child = NULL;
    CHECK(!METHOD(m, 16, bind_fn)(m, two, &iid, &child) && child);
    prop_info info;
    memset(&info, 0xab, sizeof(info));
    info.mask = 0x90;
    CHECK(!METHOD(child, 9, info_fn)(child, "Content-Type", &info));
    CHECK(info.id == 18 && info.current_type == 30 && info.count == 0xababababu);
    offsets at = {0};
    CHECK(!METHOD(m, 27, offset_fn)(m, two, &at));
    CHECK(at.body + 4 == at.end && at.end < sizeof(wire) && !memcmp(wire + at.body, "AAEC", 4));
    HANDLE found = NULL;
    CHECK(!METHOD(m, 43, text_fn)(m, 1, 0, &s, &found) && found == one);
    char buf[5];
    CHECK(!IStream_Read(s, buf, sizeof(buf), &n) && n == 5 && !memcmp(buf, "first", 5));
    CHECK(!IStream_Release(s));
    CHECK(!pMimeOleCreateByteStream(&s) && s);
    CHECK(!IStream_Write(s, bad, sizeof(bad) - 1, NULL));
    CHECK(!IStream_Seek(s, zero, STREAM_SEEK_SET, NULL));
    CHECK(IPersistStream_Load(m, s) == MISMATCH);
    CHECK(!METHOD(m, 22, count_fn)(m, ROOT, 1, &n) && n == 3);
    ULARGE_INTEGER empty = {0};
    CHECK(!IStream_SetSize(s, empty));
    CHECK(!IStream_Seek(s, zero, STREAM_SEEK_SET, NULL));
    CHECK(!IStream_Write(s, simple, sizeof(simple) - 1, NULL));
    CHECK(!IStream_Seek(s, zero, STREAM_SEEK_SET, NULL));
    CHECK(!IPersistStream_Load(m, s));
    CHECK(!IStream_Release(s));
    CHECK(METHOD(m, 27, offset_fn)(m, two, &at) == BAD_HANDLE);
    CHECK(!IPersistStream_Release(m));
    CHECK(!METHOD(child, 36, data_fn)(child, 0, &s));
    CHECK(!IUnknown_Release(child));
    CHECK(!IStream_Read(s, buf, 3, &n) && n == 3 && !memcmp(buf, "\0\1\2", 3));
    CHECK(!IStream_Release(s));
    puts("PASS inetcomm_multipart");
    return 0;
}
