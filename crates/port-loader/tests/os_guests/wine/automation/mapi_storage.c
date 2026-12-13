// Win64 MAPI attachment streams and ILockBytes, both decorated #194 exports.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <objbase.h>
#include <mapiutil.h>
#include <mapispi.h>

static const GUID bytes_iid = {0x0a, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID stream_iid = {0x0c, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID other_iid = {0xaa, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
typedef __typeof__(&HrIStorageFromStream) Open;
static int write_storage(IStorage *storage) {
    IStream *stream = NULL;
    DWORD mode = STGM_CREATE | STGM_READWRITE | STGM_SHARE_EXCLUSIVE;
    CHECK(IStorage_CreateStream(storage, L"Name", mode, 0, 0, &stream) == S_OK);
    ULONG written = 0;
    CHECK(IStream_Write(stream, "note", 4, &written) == S_OK && written == 4);
    IStream_Release(stream);
    CHECK(IStorage_Commit(storage, STGC_DEFAULT) == S_OK);
    IStorage_Release(storage);
    return 0;
}
static int read_storage(IStorage *storage, const WCHAR *name) {
    IStream *stream = NULL;
    DWORD mode = STGM_READ | STGM_SHARE_EXCLUSIVE;
    CHECK(IStorage_OpenStream(storage, name, NULL, mode, 0, &stream) == S_OK);
    IStorage_Release(storage);
    ULONG done = 0;
    char bytes[5] = {0};
    CHECK(IStream_Read(stream, bytes, 4, &done) == S_OK && done == 4 && !strcmp(bytes, "note"));
    CHECK(IStream_Write(stream, "no", 2, &done) == STG_E_ACCESSDENIED && !done);
    IStream_Release(stream);
    return 0;
}
int main(void) {
    HMODULE ole = LoadLibraryA("ole32.dll"), mapi = LoadLibraryA("mapi32.dll"),
            shim = LoadLibraryA("mapistub.dll");
    CHECK(ole && mapi && shim);
    Open first = (Open)GetProcAddress(mapi, "HrIStorageFromStream@16");
    Open second = (Open)GetProcAddress(shim, MAKEINTRESOURCEA(194));
    CHECK(first && second);
    CHECK(first == (Open)GetProcAddress(mapi, MAKEINTRESOURCEA(194)));
    CHECK(second == (Open)GetProcAddress(shim, "HrIStorageFromStream@16"));
    __typeof__(&CreateILockBytesOnHGlobal) lock = (void *)GetProcAddress(ole, "CreateILockBytesOnHGlobal");
    __typeof__(&CreateStreamOnHGlobal) create = (void *)GetProcAddress(ole, "CreateStreamOnHGlobal");
    CHECK(lock && create);
    IStorage *storage = (void *)1;
    IStream *stream = NULL;
    CHECK(create(NULL, TRUE, &stream) == S_OK);
    CHECK(first((IUnknown *)stream, &other_iid, 0, &storage) == E_NOINTERFACE && !storage);
    CHECK(first((IUnknown *)stream, NULL, 0x80, &storage) == E_INVALIDARG && !storage);
    ULONG size = 0;
    CHECK(IStream_Write(stream, "HEADER", 6, &size) == S_OK && size == 6);
    DWORD flags = STGSTRM_CURRENT | STGSTRM_CREATE | STGSTRM_MODIFY;
    CHECK(first((IUnknown *)stream, NULL, flags, &storage) == S_OK);
    CHECK(write_storage(storage) == 0);
    LARGE_INTEGER zero = {.QuadPart = 0};
    CHECK(IStream_Seek(stream, zero, STREAM_SEEK_SET, NULL) == S_OK);
    char header[7] = {0};
    CHECK(IStream_Read(stream, header, 6, &size) == S_OK && size == 6 && !strcmp(header, "HEADER"));
    CHECK(second((IUnknown *)stream, &stream_iid, STGSTRM_CURRENT, &storage) == S_OK);
    CHECK(read_storage(storage, L"Name") == 0);
    CHECK(first((IUnknown *)stream, NULL, STGSTRM_RESET, &storage) == STG_E_INVALIDHEADER && !storage);
    CHECK(IStream_Release(stream) == 0);
    ILockBytes *bytes = NULL;
    CHECK(lock(NULL, TRUE, &bytes) == S_OK);
    CHECK(second((IUnknown *)bytes, &bytes_iid, STGSTRM_CREATE | STGSTRM_MODIFY, &storage) == S_OK);
    CHECK(write_storage(storage) == 0);
    CHECK(first((IUnknown *)bytes, &bytes_iid, STGSTRM_MODIFY, &storage) == S_OK);
    CHECK(IStorage_RenameElement(storage, L"Name", L"Other") == S_OK);
    CHECK(IStorage_Commit(storage, STGC_DEFAULT) == S_OK);
    IStorage_Release(storage);
    CHECK(second((IUnknown *)bytes, &bytes_iid, STGSTRM_RESET, &storage) == S_OK);
    CHECK(ILockBytes_Release(bytes) == 1);
    CHECK(read_storage(storage, L"Other") == 0);
    puts("PASS mapi_storage");
    return 0;
}
