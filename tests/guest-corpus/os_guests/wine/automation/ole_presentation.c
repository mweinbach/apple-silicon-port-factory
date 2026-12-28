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

// Serialized DIB data, a counted UTF-16 target device and a Unicode
// CompObj extension. No installed device, files or clipboard required.
int main(void) {
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(ole);
    LOAD(CreateILockBytesOnHGlobal);
    LOAD(StgCreateDocfileOnILockBytes);
    LOAD(WriteFmtUserTypeStg);
    LOAD(ReadFmtUserTypeStg);
    LOAD(OleConvertOLESTREAMToIStorage);
    LOAD(OleConvertIStorageToOLESTREAM);
    LOAD(OleConvertOLESTREAMToIStorageEx);
    LOAD(OleConvertIStorageToOLESTREAMEx);
    LOAD(ReleaseStgMedium);
    LOAD(CoTaskMemFree);
    ILockBytes *backing = NULL;
    IStorage *storage = NULL;
    const DWORD mode = STGM_READWRITE | STGM_SHARE_EXCLUSIVE | STGM_CREATE;
    CHECK(pCreateILockBytesOnHGlobal(NULL, TRUE, &backing) == S_OK);
    CHECK(pStgCreateDocfileOnILockBytes(backing, mode, 0, &storage) == S_OK);
    static OLESTREAMVTBL table = {read_bytes, write_bytes};
    static const BYTE prefix[] = {1,   5,   0,   0,  2, 0, 0, 0,    8,    0,    0,    0,  'F', 'i', 'x', 't',
                                  'u', 'r', 'e', 0,  0, 0, 0, 0,    0,    0,    0,    0,  3,   0,   0,   0,
                                  4,   5,   6,   1,  5, 0, 0, 5,    0,    0,    0,    4,  0,   0,   0,   'D',
                                  'I', 'B', 0,   40, 0, 0, 0, 0xec, 0xff, 0xff, 0xff, 44, 0,   0,   0};
    static const BYTE dib[] = {40, 0, 0, 0, 1, 0, 0, 0, 1, 0, 0, 0, 1, 0, 32, 0, 0, 0, 0,    0,    4,    0,
                               0,  0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,  0, 0, 0, 0x33, 0x22, 0x11, 0};
    Stream in = {0}, out = {0};
    in.iface.lpstbl = out.iface.lpstbl = &table;
    in.limit = out.limit = sizeof(in.bytes);
    memcpy(in.bytes, prefix, sizeof(prefix));
    memcpy(in.bytes + sizeof(prefix), dib, sizeof(dib));
    in.size = sizeof(prefix) + sizeof(dib);
    BYTE target[] = {0, 16, 0, 0, 0, 12, 0, 0, 0, 0, 0, 0, 0, 'A', 0, 0, 0};
    const DVTARGETDEVICE *device = (const DVTARGETDEVICE *)(target + 1);
    in.bytes[sizeof(prefix) + 20] = 12;
    CHECK(pOleConvertOLESTREAMToIStorage(&in.iface, storage, device) == CONVERT10_E_OLESTREAM_FMT);
    in.cursor = 0;
    in.bytes[sizeof(prefix) + 20] = 4;
    CHECK(pOleConvertOLESTREAMToIStorage(&in.iface, storage, device) == S_OK);
    IStream *pres = NULL;
    CHECK(IStorage_OpenStream(storage, L"\2OlePres000", NULL, STGM_READ | STGM_SHARE_EXCLUSIVE, 0, &pres) ==
          S_OK);
    BYTE readback[22];
    const BYTE expected[] = {255, 255, 255, 255, 8, 0, 0, 0, 10, 0, 0, 0, 8, 0, 0, 0, 0, 0, 0, 0, 'A', 0};
    ULONG got = 0;
    CHECK(IStream_Read(pres, readback, sizeof(readback), &got) == S_OK);
    CHECK(got == sizeof(expected) && !memcmp(readback, expected, sizeof(expected)));
    CHECK(IStream_Release(pres) == 0);
    CHECK(pOleConvertIStorageToOLESTREAM(storage, &out.iface) == S_OK);
    CHECK(in.size == out.size && !memcmp(in.bytes, out.bytes, in.size));
    CHECK(IStorage_Release(storage) == 0);
    CHECK(ILockBytes_Release(backing) == 0);

    CHECK(pCreateILockBytesOnHGlobal(NULL, TRUE, &backing) == S_OK);
    CHECK(pStgCreateDocfileOnILockBytes(backing, mode, 0, &storage) == S_OK);
    STGMEDIUM medium = {0};
    CLIPFORMAT cf = 0;
    LONG width = 0, height = 0;
    DWORD size = 0;
    CHECK(pOleConvertOLESTREAMToIStorageEx(&out.iface, storage, &cf, &width, &height, &size, &medium) ==
          S_OK);
    CHECK(cf == CF_DIB && width == 40 && height == 20 && size == sizeof(dib));
    CHECK(medium.tymed == TYMED_HGLOBAL && medium.hGlobal);
    void *data = GlobalLock(medium.hGlobal);
    CHECK(data && !memcmp(data, dib, sizeof(dib)));
    GlobalUnlock(medium.hGlobal);
    out.size = out.cursor = 0;
    CHECK(pOleConvertIStorageToOLESTREAMEx(storage, cf, width, height, size, &medium, &out.iface) == S_OK);
    CHECK(in.size == out.size && !memcmp(in.bytes, out.bytes, in.size));
    pReleaseStgMedium(&medium);
    WCHAR label[] = {'T', 0x8868, 0xd83d, 0xdcc4, 0};
    WCHAR *saved = NULL;
    CHECK(pWriteFmtUserTypeStg(storage, CF_UNICODETEXT, label) == S_OK);
    CHECK(pReadFmtUserTypeStg(storage, &cf, &saved) == S_OK);
    CHECK(cf == CF_UNICODETEXT && saved && !memcmp(saved, label, sizeof(label)));
    pCoTaskMemFree(saved);
    CHECK(IStorage_Release(storage) == 0);
    CHECK(ILockBytes_Release(backing) == 0);
    puts("PASS ole_presentation");
    return 0;
}
