#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <objidl.h>
#include <shtypes.h>

int main(void) {
    HMODULE util = LoadLibraryW(L"shlwapi.dll");
    HMODULE shell = LoadLibraryW(L"shell32.dll");
    CHECK(util && shell);
#define ORD(module, n) ((void *)GetProcAddress(module, MAKEINTRESOURCEA(n)))
    HRESULT(WINAPI * read_pidl)(IStream *, PIDLIST_RELATIVE *) = ORD(util, 512);
    HRESULT(WINAPI * write_pidl)(IStream *, PCUIDLIST_RELATIVE) = ORD(util, 513);
    HRESULT(WINAPI * load)(IStream *, PIDLIST_RELATIVE *) = ORD(shell, 26);
    HRESULT(WINAPI * save)(IStream *, PCUIDLIST_RELATIVE) = ORD(shell, 27);
    void(WINAPI * release)(PIDLIST_RELATIVE) = ORD(shell, 155);
    HRESULT(WINAPI * wrap)(BYTE *, DWORD, DWORD, IStream **) =
        (void *)GetProcAddress(util, "SHCreateStreamWrapper");
    CHECK(read_pidl && (void *)read_pidl == (void *)GetProcAddress(util, "IStream_ReadPidl"));
    CHECK(write_pidl && (void *)write_pidl == (void *)GetProcAddress(util, "IStream_WritePidl"));
    CHECK(load && save && release && wrap);

    BYTE source[] = {0xcc, 3, 0, 0x45, 4, 0, 0x51, 0x52, 0, 0};
    PCUIDLIST_RELATIVE pidl = (PCUIDLIST_RELATIVE)(source + 1);
    const BYTE expected[] = {9, 0, 3, 0, 0x45, 4, 0, 0x51, 0x52, 0, 0};
    BYTE empty[] = {0, 0};
    BYTE malformed[] = {4, 0, 5, 0, 0, 0};
    IStream *stream = NULL;
    CHECK(wrap(NULL, 0, 0, &stream) == S_OK && stream);
    CHECK(write_pidl(stream, pidl) == S_OK);
    CHECK(save(stream, pidl) == S_OK);
    CHECK(write_pidl(stream, (PCUIDLIST_RELATIVE)empty) == S_OK);
    CHECK(IStream_Write(stream, malformed, sizeof(malformed), NULL) == S_OK);
    LARGE_INTEGER zero = {0};
    CHECK(IStream_Seek(stream, zero, STREAM_SEEK_SET, NULL) == S_OK);
    BYTE wire[sizeof(expected)] = {0};
    ULONG count = 0;
    CHECK(IStream_Read(stream, wire, sizeof(wire), &count) == S_OK);
    CHECK(count == sizeof(wire) && !memcmp(wire, expected, count));
    CHECK(IStream_Seek(stream, zero, STREAM_SEEK_SET, NULL) == S_OK);

    PIDLIST_RELATIVE first = NULL;
    CHECK(load(stream, &first) == S_OK && first && !memcmp(first, source + 1, 9));
    BYTE bytes[10];
    memset(bytes, 0xcc, sizeof(bytes));
    memcpy(bytes + 1, &first, sizeof(first));
    PIDLIST_RELATIVE *out = (PIDLIST_RELATIVE *)(bytes + 1);
    CHECK(read_pidl(stream, out) == S_OK);
    PIDLIST_RELATIVE second = NULL;
    memcpy(&second, bytes + 1, sizeof(second));
    CHECK(second && first != second && !memcmp(second, source + 1, 9));
    CHECK(!memcmp(first, source + 1, 9));
    release(first);
    release(second);
    CHECK(read_pidl(stream, out) == S_OK);
    memcpy(&second, bytes + 1, sizeof(second));
    CHECK(second && !memcmp(second, empty, sizeof(empty)));
    release(second);
    CHECK(FAILED(read_pidl(stream, out)));
    memcpy(&second, bytes + 1, sizeof(second));
    CHECK(!second && bytes[0] == 0xcc && bytes[9] == 0xcc);
    CHECK(IStream_Release(stream) == 0);
    puts("PASS shlwapi_pidl");
    return 0;
}
