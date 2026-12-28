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
    BYTE bytes[32768];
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

// MS-CFB v4 uses a padded 4096-byte header and 4096-byte sectors.
// The shared structured-storage writer serializes back to v3.
enum { S = 4096, END = 0xfffffffeu, FAT = 0xfffffffdu };
static void dword(BYTE *dest, DWORD value) {
    memcpy(dest, &value, 4);
}
static DWORD readword(const BYTE *src) {
    DWORD value;
    memcpy(&value, src, 4);
    return value;
}
static void entry(BYTE *dst, LPCWSTR name, BYTE kind, DWORD start, DWORD size) {
    size_t length = 2;
    while (name[length / 2 - 1])
        length += 2;
    memcpy(dst, name, length);
    dst[64] = (BYTE)length;
    dst[66] = kind;
    dst[67] = 1;
    memset(dst + 68, 0xff, 12);
    dword(dst + 116, start);
    dword(dst + 120, size);
}
static void compound(BYTE *p) {
    static const BYTE magic[] = {0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1};
    static const BYTE version[] = {0x3e, 0, 4, 0, 0xfe, 0xff, 12, 0, 6, 0};
    memset(p, 0, 6 * S);
    memcpy(p, magic, sizeof(magic));
    memcpy(p + 24, version, sizeof(version));
    dword(p + 40, 1);
    dword(p + 44, 1);
    dword(p + 56, S);
    dword(p + 60, 2);
    dword(p + 64, 1);
    dword(p + 68, END);
    memset(p + 76, 0xff, 512 - 76);
    dword(p + 76, 1);

    entry(p + S, L"Root Entry", 5, 3, 64);
    entry(p + S + 128, L"Big", 2, 4, S);
    entry(p + S + 256, L"Small", 2, 0, 3);
    dword(p + S + 76, 1);
    dword(p + S + 128 + 72, 2);
    p[S + 256 + 67] = 0;
    memset(p + 2 * S, 0xff, 2 * S);
    for (int i = 0; i < 5; ++i)
        dword(p + 2 * S + 4 * i, i == 1 ? FAT : END);
    dword(p + 3 * S, END);
    memcpy(p + 4 * S, "abc", 3);
    for (unsigned i = 0; i < S; ++i)
        p[5 * S + i] = (BYTE)(i % 251);
}
static BOOL stream_bytes(IStorage *storage, LPCWSTR name, BYTE *dst, ULONG size) {
    IStream *s = NULL;
    ULONG got = 0;
    if (IStorage_OpenStream(storage, name, NULL, STGM_READ | STGM_SHARE_EXCLUSIVE, 0, &s) != S_OK)
        return FALSE;
    HRESULT result = IStream_Read(s, dst, size, &got);
    IStream_Release(s);
    return result == S_OK && got == size;
}

int main(void) {
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(ole);
    LOAD(CreateILockBytesOnHGlobal);
    LOAD(StgCreateDocfileOnILockBytes);
    LOAD(OleConvertOLESTREAMToIStorage);
    LOAD(OleConvertIStorageToOLESTREAM);
    ILockBytes *backing = NULL;
    IStorage *storage = NULL;
    const DWORD mode = STGM_READWRITE | STGM_SHARE_EXCLUSIVE | STGM_CREATE;
    CHECK(pCreateILockBytesOnHGlobal(NULL, TRUE, &backing) == S_OK);
    CHECK(pStgCreateDocfileOnILockBytes(backing, mode, 0, &storage) == S_OK);
    static OLESTREAMVTBL table = {read_bytes, write_bytes};
    static Stream in, out;
    in.iface.lpstbl = out.iface.lpstbl = &table;
    in.limit = out.limit = sizeof(in.bytes);
    static const BYTE prefix[] = {1,   5,   0,   0, 2, 0, 0, 0, 8, 0, 0, 0, 'F', 'i', 'x', 't',
                                  'u', 'r', 'e', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,   0,   0,   0};
    // Two WORD-aligned 24-bit rows, each six bytes.
    static const BYTE bitmap[] = {1,   5,   0,   0,   5, 0,  0, 0, 7,  0,    0,    0,    'B',  'I',
                                  'T', 'M', 'A', 'P', 0, 71, 0, 0, 0,  0xd4, 0xff, 0xff, 0xff, 22,
                                  0,   0,   0,   0,   0, 2,  0, 2, 0,  6,    0,    1,    24,   1,
                                  2,   3,   4,   5,   6, 7,  8, 9, 10, 11,   12};
    memcpy(in.bytes, prefix, sizeof(prefix));
    BYTE *file = in.bytes + sizeof(prefix);
    dword(file - 4, 6 * S);
    compound(file);
    memcpy(file + 6 * S, bitmap, sizeof(bitmap));
    in.size = sizeof(prefix) + 6 * S + sizeof(bitmap);
    BYTE buf[S];
    file[S - 1] = 1;
    CHECK(pOleConvertOLESTREAMToIStorage(&in.iface, storage, NULL) == CONVERT10_E_STG_FMT);
    CHECK(!stream_bytes(storage, L"Big", buf, 1));
    file[S - 1] = 0;
    in.cursor = 0;
    CHECK(pOleConvertOLESTREAMToIStorage(&in.iface, storage, NULL) == S_OK);
    CHECK(stream_bytes(storage, L"Small", buf, 3) && !memcmp(buf, "abc", 3));
    CHECK(stream_bytes(storage, L"Big", buf, S) && !memcmp(buf, file + 5 * S, S));
    CHECK(stream_bytes(storage, L"\2OlePres000", buf, 96));
    CHECK(readword(buf + 4) == CF_DIB && readword(buf + 8) == 4);
    CHECK(readword(buf + 28) == 71 && readword(buf + 32) == 44);
    CHECK(readword(buf + 36) == 56 && readword(buf + 40) == 40);
    CHECK(readword(buf + 44) == 2 && readword(buf + 48) == 2);
    CHECK(!memcmp(buf + 80, "\7\10\11", 3));
    CHECK(!memcmp(buf + 88, "\1\2\3", 3));
    CHECK(pOleConvertIStorageToOLESTREAM(storage, &out.iface) == S_OK);
    CHECK(out.size >= sizeof(prefix) + 512);
    CHECK(!memcmp(in.bytes, out.bytes, sizeof(prefix) - 4));
    BYTE *saved = out.bytes + sizeof(prefix);
    CHECK(!memcmp(saved, file, 8));
    CHECK(saved[26] == 3 && saved[30] == 9);
    DWORD size = readword(saved - 4);
    CHECK(size >= 512 && size < out.size - sizeof(prefix) - 16);
    CHECK(!memcmp(saved + size + 12, "DIB", 4));
    CHECK(IStorage_Release(storage) == 0);
    CHECK(ILockBytes_Release(backing) == 0);
    puts("PASS ole_compound");
    return 0;
}
