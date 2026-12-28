// Offline IMimeHeaderTable through its IPersistStream prefix, preserving
// duplicate fields, the following body, and independent enumerator storage.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <objbase.h>
#include <stddef.h>
typedef struct {
    HANDLE row;
    LPSTR name, value;
    ULONG length;
    DWORD_PTR reserved;
} header_row;
typedef struct {
    DWORD number, start, colon, end;
} row_info;
_Static_assert(sizeof(header_row) == 40, "ENUMHEADERROW size");
_Static_assert(offsetof(header_row, length) == 24, "text count");
typedef HRESULT(WINAPI *create_fn)(IPersistStream **);
typedef HRESULT(WINAPI *stream_fn)(IStream **);
typedef HRESULT(WINAPI *allocator_fn)(IUnknown **);
typedef HRESULT(STDMETHODCALLTYPE *append_fn)(IPersistStream *, LPCSTR, DWORD, LPCSTR, ULONG, HANDLE *);
typedef HRESULT(STDMETHODCALLTYPE *count_fn)(IPersistStream *, LPCSTR, ULONG *);
typedef HRESULT(STDMETHODCALLTYPE *info_fn)(IPersistStream *, HANDLE, row_info *);
typedef HRESULT(STDMETHODCALLTYPE *enum_fn)(IPersistStream *, LPCSTR, DWORD, IUnknown **);
typedef HRESULT(STDMETHODCALLTYPE *next_fn)(IUnknown *, ULONG, header_row *, ULONG *);
typedef HRESULT(STDMETHODCALLTYPE *free_fn)(IUnknown *, ULONG, header_row *, BYTE);
#define METHOD(obj, slot, type) ((type)(*(void ***)(obj))[slot])
#define LOAD(type, sym)                               \
    type p##sym = (void *)GetProcAddress(mime, #sym); \
    CHECK(p##sym)
int main(void) {
    HMODULE mime = LoadLibraryA("inetcomm.dll");
    CHECK(mime);
    LOAD(create_fn, MimeOleCreateHeaderTable);
    LOAD(stream_fn, MimeOleCreateVirtualStream);
    LOAD(allocator_fn, MimeOleGetAllocator);
    IPersistStream *table = NULL;
    CHECK(pMimeOleCreateHeaderTable(NULL) == E_INVALIDARG);
    CHECK(!pMimeOleCreateHeaderTable(&table) && table);
    IStream *input = NULL;
    CHECK(!pMimeOleCreateVirtualStream(&input) && input);
    const char data[] = "Received: first\r\nSubject: x\r\nReceived: second\r\n\r\nBody";
    ULONG n = 0;
    CHECK(!IStream_Write(input, data, sizeof(data) - 1, &n) && n == sizeof(data) - 1);
    LARGE_INTEGER zero = {0};
    CHECK(!IStream_Seek(input, zero, STREAM_SEEK_SET, NULL));
    CHECK(!IPersistStream_Load(table, input));
    CHECK(IPersistStream_IsDirty(table) == S_FALSE);
    char tail[4];
    CHECK(!IStream_Read(input, tail, sizeof(tail), &n) && n == sizeof(tail) && !memcmp(tail, "Body", 4));
    CHECK(!IStream_Release(input));
    CHECK(!METHOD(table, 10, count_fn)(table, "rEcEiVed", &n) && n == 2);
    HANDLE last = NULL;
    CHECK(!METHOD(table, 11, append_fn)(table, NULL, 1, "X-Tag: odd", 10, &last) && last);
    CHECK(METHOD(table, 11, append_fn)(table, "X-Tag", 0, "z\r\nY: x", 7, NULL) == E_INVALIDARG);
    CHECK(IPersistStream_IsDirty(table) == S_OK);
    row_info info = {0};
    CHECK(!METHOD(table, 15, info_fn)(table, last, &info));
    CHECK(info.colon == info.start + 5 && info.end == info.start + 12);
    ULARGE_INTEGER bytes;
    CHECK(!IPersistStream_GetSizeMax(table, &bytes) && bytes.QuadPart == info.end + 2);
    IUnknown *rows = NULL;
    CHECK(!METHOD(table, 17, enum_fn)(table, "Received", 0, &rows) && rows);
    IStream *output = NULL;
    CHECK(!pMimeOleCreateVirtualStream(&output) && output);
    CHECK(!IPersistStream_Save(table, output, TRUE));
    CHECK(IPersistStream_IsDirty(table) == S_FALSE);
    CHECK(!IPersistStream_Release(table));
    CHECK(!IStream_Seek(output, zero, STREAM_SEEK_SET, NULL));
    const char expected[] = "Received: first\r\nSubject: x\r\nReceived: second\r\nX-Tag: odd\r\n\r\n";
    char wire[sizeof(expected) - 1];
    CHECK(!IStream_Read(output, wire, sizeof(wire), &n) && n == sizeof(wire));
    CHECK(!memcmp(wire, expected, sizeof(wire)));
    CHECK(!IStream_Release(output));
    header_row entries[3] = {0};
    CHECK(METHOD(rows, 3, next_fn)(rows, 3, entries, &n) == S_FALSE && n == 2);
    CHECK(!IUnknown_Release(rows));
    CHECK(entries[0].row && entries[0].row != entries[1].row);
    CHECK(!strcmp(entries[0].name, "Received") && !strcmp(entries[0].value, "first"));
    CHECK(entries[1].length == 6 && !strcmp(entries[1].value, "second"));
    IUnknown *allocator = NULL;
    CHECK(!pMimeOleGetAllocator(&allocator) && allocator);
    CHECK(!METHOD(allocator, 13, free_fn)(allocator, n, entries, FALSE));
    IUnknown_Release(allocator);
    puts("PASS inetcomm_table");
    return 0;
}
