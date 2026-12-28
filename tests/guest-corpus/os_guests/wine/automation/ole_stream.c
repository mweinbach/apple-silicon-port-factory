// Exercise both OLE 1.0 callback directions entirely in memory.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#define COBJMACROS
#include "check.h"
#include <ole2.h>
#define LOAD(name)                                                  \
    __typeof__(&name) p##name = (void *)GetProcAddress(ole, #name); \
    CHECK(p##name)

typedef struct {
    OLESTREAM iface;
    BYTE bytes[8192];
    DWORD size, cursor, calls, limit;
} Stream;

static DWORD CALLBACK read_bytes(OLESTREAM *iface, void *dst, DWORD count) {
    Stream *s = (Stream *)iface;
    ++s->calls;
    if (count > s->limit)
        count = s->limit;
    if (count > s->size - s->cursor)
        count = s->size - s->cursor;
    memcpy(dst, s->bytes + s->cursor, count);
    s->cursor += count;
    return count;
}

static DWORD CALLBACK write_bytes(OLESTREAM *iface, const void *src, DWORD count) {
    Stream *s = (Stream *)iface;
    ++s->calls;
    if (count > s->limit)
        count = s->limit;
    if (count > sizeof(s->bytes) - s->size)
        return 0;
    memcpy(s->bytes + s->size, src, count);
    s->size += count;
    return count;
}

int main(void) {
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(ole);
    LOAD(CreateILockBytesOnHGlobal);
    LOAD(StgCreateDocfileOnILockBytes);
    LOAD(WriteFmtUserTypeStg);
    LOAD(ReadFmtUserTypeStg);
    LOAD(OleConvertOLESTREAMToIStorage);
    LOAD(OleConvertIStorageToOLESTREAM);
    LOAD(CoTaskMemFree);
    ILockBytes *backing = NULL;
    IStorage *storage = NULL;
    const DWORD mode = STGM_READWRITE | STGM_SHARE_EXCLUSIVE | STGM_CREATE;
    CHECK(pCreateILockBytesOnHGlobal(NULL, TRUE, &backing) == S_OK);
    CHECK(pStgCreateDocfileOnILockBytes(backing, mode, 0, &storage) == S_OK);
    OLESTREAMVTBL table = {read_bytes, write_bytes};
    static const BYTE embedded[] = {
        1, 5, 0, 0, 2, 0, 0, 0, 8, 0, 0, 0, 'F', 'i', 'x', 't', 'u', 'r', 'e', 0, 0, 0, 0,
        0, 0, 0, 0, 0, 5, 0, 0, 0, 2, 3, 0, 6,   8,   1,   5,   0,   0,   0,   0, 0, 0,
    };
    Stream input = {0}, output = {0};
    input.iface.lpstbl = output.iface.lpstbl = &table;
    input.limit = output.limit = sizeof(input.bytes);
    memcpy(input.bytes, embedded, sizeof(embedded));
    input.size = sizeof(embedded) - 1;
    CHECK(pOleConvertOLESTREAMToIStorage(&input.iface, storage, NULL) == CONVERT10_E_OLESTREAM_GET);
    IStream *native = NULL;
    CHECK(IStorage_OpenStream(storage, L"\1Ole10Native", NULL, STGM_READ | STGM_SHARE_EXCLUSIVE, 0,
                              &native) == STG_E_FILENOTFOUND);
    input.size = sizeof(embedded);
    input.cursor = 0;
    CHECK(pOleConvertOLESTREAMToIStorage(&input.iface, storage, NULL) == S_OK);
    CHECK(input.cursor == input.size && input.calls > 1);
    CHECK(IStorage_OpenStream(storage, L"\1Ole10Native", NULL, STGM_READ | STGM_SHARE_EXCLUSIVE, 0,
                              &native) == S_OK);
    BYTE data[9];
    ULONG read = 0;
    CHECK(IStream_Read(native, data, sizeof(data), &read) == S_OK && read == sizeof(data));
    CHECK(memcmp(data, embedded + 28, sizeof(data)) == 0);
    CHECK(IStream_Release(native) == 0);
    CHECK(pOleConvertIStorageToOLESTREAM(storage, &output.iface) == S_OK);
    CHECK(output.size == sizeof(embedded) && !memcmp(embedded, output.bytes, output.size));
    output.limit = 3;
    CHECK(pOleConvertIStorageToOLESTREAM(storage, &output.iface) == CONVERT10_E_OLESTREAM_PUT);
    CHECK(IStorage_Release(storage) == 0);
    CHECK(ILockBytes_Release(backing) == 0);

    CHECK(pCreateILockBytesOnHGlobal(NULL, TRUE, &backing) == S_OK);
    CHECK(pStgCreateDocfileOnILockBytes(backing, mode, 0, &storage) == S_OK);
    CHECK(pWriteFmtUserTypeStg(storage, CF_TEXT, L"CFB record") == S_OK);
    output.size = output.cursor = 0;
    output.limit = sizeof(output.bytes);
    CHECK(pOleConvertIStorageToOLESTREAM(storage, &output.iface) == S_OK);
    CHECK(output.size > 512 && output.bytes[24] == 0xd0 && output.bytes[25] == 0xcf);
    CHECK(IStorage_Release(storage) == 0);
    CHECK(ILockBytes_Release(backing) == 0);

    CHECK(pCreateILockBytesOnHGlobal(NULL, TRUE, &backing) == S_OK);
    CHECK(pStgCreateDocfileOnILockBytes(backing, mode, 0, &storage) == S_OK);
    CHECK(pOleConvertOLESTREAMToIStorage(&output.iface, storage, NULL) == S_OK);
    CLIPFORMAT cf = 0;
    WCHAR *name = NULL;
    CHECK(pReadFmtUserTypeStg(storage, &cf, &name) == S_OK);
    CHECK(cf == CF_TEXT && name && !wcscmp(name, L"CFB record"));
    pCoTaskMemFree(name);
    CHECK(IStorage_Release(storage) == 0);
    CHECK(ILockBytes_Release(backing) == 0);
    puts("PASS ole_stream");
    return 0;
}
