// Single-part MIME wire bytes, body and transfer encoding. Vtable slots
// use the IMimeMessageTree and IMimeBody contracts in mimeole.idl.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <objbase.h>
typedef struct {
    LPSTR name, data;
} param;
typedef struct {
    DWORD boundary, header, body, end;
} offsets;
typedef struct {
    LPCSTR primary, sub;
    DWORD reserved;
} find_body;
typedef HRESULT(WINAPI *create_fn)(IUnknown *, IPersistStream **);
typedef HRESULT(WINAPI *stream_fn)(IStream **);
typedef HRESULT(WINAPI *allocator_fn)(IUnknown **);
typedef HRESULT(STDMETHODCALLTYPE *bind_fn)(IPersistStream *, HANDLE, REFIID, IUnknown **);
typedef HRESULT(STDMETHODCALLTYPE *param_fn)(IUnknown *, LPCSTR, ULONG *, param **);
typedef HRESULT(STDMETHODCALLTYPE *free_fn)(IUnknown *, ULONG, param *, BYTE);
typedef HRESULT(STDMETHODCALLTYPE *offset_fn)(IPersistStream *, HANDLE, offsets *);
typedef HRESULT(STDMETHODCALLTYPE *source_fn)(IPersistStream *, IStream **, DWORD);
typedef HRESULT(STDMETHODCALLTYPE *size_fn)(IPersistStream *, ULONG *, DWORD);
typedef HRESULT(STDMETHODCALLTYPE *find_fn)(IPersistStream *, find_body *, HANDLE *);
typedef HRESULT(STDMETHODCALLTYPE *text_fn)(IPersistStream *, DWORD, DWORD, IStream **, HANDLE *);
typedef HRESULT(STDMETHODCALLTYPE *set_text_fn)(IPersistStream *, DWORD, DWORD, HANDLE, IStream *, HANDLE *);
#define METHOD(obj, slot, type) ((type)(*(void ***)(obj))[slot])
#define LOAD(type, sym)                               \
    type p##sym = (void *)GetProcAddress(mime, #sym); \
    CHECK(p##sym)
#define ROOT ((HANDLE)(UINT_PTR) - 1)
#define NOT_FOUND ((HRESULT)0x800cce05)
#define BAD_TEXT ((HRESULT)0x800cce38)
static const GUID body_iid = {0xc558834c, 0x7f86, 0x11d0, {0x82, 0x52, 0x00, 0xc0, 0x4f, 0xd8, 0x5a, 0xb4}};

int main(void) {
    HMODULE mime = LoadLibraryA("inetcomm.dll");
    CHECK(mime);
    LOAD(create_fn, MimeOleCreateMessage);
    LOAD(stream_fn, MimeOleCreateVirtualStream);
    LOAD(allocator_fn, MimeOleGetAllocator);
    IPersistStream *message = NULL;
    CHECK(!pMimeOleCreateMessage(NULL, &message) && message);
    ULONG len = 123;
    CHECK(METHOD(message, 10, size_fn)(message, &len, 0) == NOT_FOUND && len == 123);
    IStream *source = NULL;
    CHECK(!pMimeOleCreateVirtualStream(&source) && source);
    const char wire[] = "Subject: first\r\nContent-Type: text/plain;\r\n charset=\"utf-8\"; x=\"one;two\"\r\n"
                        "Content-Transfer-Encoding: base64\r\n\r\nY2Fmw6k=";
    CHECK(!IStream_Write(source, wire, sizeof(wire) - 1, &len) && len == sizeof(wire) - 1);
    LARGE_INTEGER zero = {0};
    CHECK(!IStream_Seek(source, zero, STREAM_SEEK_SET, NULL));
    CHECK(!IPersistStream_Load(message, source));
    CHECK(!IStream_Release(source));
    CHECK(!METHOD(message, 10, size_fn)(message, &len, 1) && len == sizeof(wire) - 1);
    CHECK(METHOD(message, 10, size_fn)(message, &len, 2) == E_NOTIMPL);
    IUnknown *body = NULL;
    CHECK(!METHOD(message, 16, bind_fn)(message, ROOT, &body_iid, &body) && body);
    param *params = NULL;
    CHECK(!METHOD(body, 21, param_fn)(body, (LPCSTR)(UINT_PTR)18, &len, &params) && len == 2);
    CHECK(params && !strcmp(params[0].name, "charset") && !strcmp(params[0].data, "utf-8"));
    CHECK(!strcmp(params[1].data, "one;two"));
    IUnknown *allocator = NULL;
    CHECK(!pMimeOleGetAllocator(&allocator) && allocator);
    CHECK(!METHOD(allocator, 9, free_fn)(allocator, len, params, TRUE));
    IUnknown_Release(allocator);
    offsets places = {0};
    CHECK(!METHOD(message, 27, offset_fn)(message, ROOT, &places));
    CHECK(places.end == sizeof(wire) - 1 && places.body + 8 == places.end);
    find_body query = {"text", NULL, ~0u};
    HANDLE h = NULL;
    CHECK(!METHOD(message, 23, find_fn)(message, &query, &h) && h && query.reserved == (DWORD)(UINT_PTR)h);
    CHECK(METHOD(message, 24, find_fn)(message, &query, &h) == NOT_FOUND && !h);
    IStream *text = NULL;
    CHECK(METHOD(message, 43, text_fn)(message, 2, 0, &text, &h) == NOT_FOUND && !text && !h);
    CHECK(METHOD(message, 43, text_fn)(message, 7, 0, &text, &h) == BAD_TEXT && !text);
    CHECK(!METHOD(message, 43, text_fn)(message, 1, 7, &text, &h) && text && h);
    WCHAR wide[4];
    CHECK(!IStream_Read(text, wide, sizeof(wide), &len) && len == sizeof(wide));
    CHECK(!memcmp(wide, L"caf\x00e9", sizeof(wide)));
    CHECK(!IStream_Seek(text, zero, STREAM_SEEK_SET, NULL));
    IPersistStream *html = NULL;
    CHECK(!pMimeOleCreateMessage(NULL, &html));
    CHECK(!METHOD(html, 44, set_text_fn)(html, 2, 7, NULL, text, &h) && h);
    CHECK(METHOD(html, 44, set_text_fn)(html, 1, 7, h, text, &h) == E_NOTIMPL && !h);
    CHECK(!IStream_Release(text));
    CHECK(!METHOD(html, 43, text_fn)(html, 2, 0, &text, &h));
    CHECK(!IPersistStream_Release(html));
    char utf[5];
    CHECK(!IStream_Read(text, utf, sizeof(utf), &len) && len == sizeof(utf));
    CHECK(!memcmp(utf, "caf\xc3\xa9", 5));
    CHECK(!IStream_Release(text));
    CHECK(!METHOD(message, 9, source_fn)(message, &source, 0));
    IUnknown_Release(body);
    CHECK(!IPersistStream_Release(message));
    char original[sizeof(wire) - 1];
    CHECK(!IStream_Read(source, original, sizeof(original), &len) && len == sizeof(original));
    CHECK(!memcmp(original, wire, len));
    CHECK(!IStream_Release(source));
    puts("PASS inetcomm_body");
    return 0;
}
