// Existing temporary file and caller-owned ILockBytes tested locally.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <objbase.h>

typedef HRESULT(WINAPI *FromFile)(LPCOLESTR, IFillLockBytes **);
typedef HRESULT(WINAPI *FromBytes)(ILockBytes *, IFillLockBytes **);
static const GUID iid_lock = {0x0a, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static const GUID iid_unknown = {0, 0, 0, {0xc0, 0, 0, 0, 0, 0, 0, 0x46}};
static int fill(IFillLockBytes *writer) {
    ILockBytes *reader = NULL;
    IUnknown *owner = NULL;
    CHECK(IFillLockBytes_QueryInterface(writer, &iid_lock, (void **)&reader) == S_OK);
    CHECK(ILockBytes_QueryInterface(reader, &iid_unknown, (void **)&owner) == S_OK);
    CHECK((void *)owner == (void *)writer);
    IUnknown_Release(owner);
    ULARGE_INTEGER zero = {.QuadPart = 0}, expected = {.QuadPart = 5};
    BYTE payload[6] = {0};
    ULONG done = 99;
    CHECK(ILockBytes_ReadAt(reader, zero, payload, 1, &done) == E_PENDING && done == 0);
    CHECK(IFillLockBytes_SetFillSize(writer, expected) == S_OK);
    CHECK(IFillLockBytes_FillAppend(writer, "ab", 2, &done) == S_OK && done == 2);
    CHECK(ILockBytes_ReadAt(reader, zero, payload, 3, &done) == E_PENDING && done == 0);
    CHECK(ILockBytes_ReadAt(reader, zero, payload, 6, &done) == E_FAIL && done == 0);
    CHECK(ILockBytes_ReadAt(reader, zero, payload, 2, &done) == S_OK && done == 2 &&
          !memcmp(payload, "ab", 2));
    CHECK(IFillLockBytes_FillAt(writer, zero, "zz", 2, &done) == E_NOTIMPL && done == 0);
    CHECK(IFillLockBytes_FillAppend(writer, "cde", 3, &done) == S_OK && done == 3);
    CHECK(IFillLockBytes_Terminate(writer, FALSE) == S_OK);
    IFillLockBytes_Release(writer);
    CHECK(ILockBytes_ReadAt(reader, zero, payload, 5, &done) == S_OK && done == 5);
    CHECK(!memcmp(payload, "abcde", 5));
    STATSTG info;
    CHECK(ILockBytes_Stat(reader, &info, STATFLAG_NONAME) == S_OK);
    CHECK(info.cbSize.QuadPart == 5 && info.type == STGTY_LOCKBYTES);
    CHECK(ILockBytes_Release(reader) == 0);
    return 0;
}
int main(void) {
    HMODULE ole = LoadLibraryA("ole32.dll");
    CHECK(ole);
    FromBytes bytes = (FromBytes)GetProcAddress(ole, "StgGetIFillLockBytesOnILockBytes");
    FromFile file = (FromFile)GetProcAddress(ole, "StgGetIFillLockBytesOnFile");
    __typeof__(&CreateILockBytesOnHGlobal) make = (void *)GetProcAddress(ole, "CreateILockBytesOnHGlobal");
    CHECK(bytes && file && make);
    ILockBytes *source = NULL;
    IFillLockBytes *writer = NULL;
    CHECK(make(NULL, TRUE, &source) == S_OK);
    CHECK(bytes(source, &writer) == S_OK);
    CHECK(ILockBytes_Release(source) == 1);
    CHECK(fill(writer) == 0);
    const WCHAR *dir = L"C:\\ole_fill_probe", *name = L"C:\\ole_fill_probe\\guest.dat";
    CHECK(CreateDirectoryW(dir, NULL));
    HANDLE h = CreateFileW(name, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(h != INVALID_HANDLE_VALUE && CloseHandle(h));
    CHECK(file(name, &writer) == S_OK);
    CHECK(fill(writer) == 0);
    h = CreateFileW(name, GENERIC_READ, 0, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(h != INVALID_HANDLE_VALUE);
    char data[6] = {0};
    DWORD done = 0;
    CHECK(ReadFile(h, data, 6, &done, NULL) && done == 5 && !strcmp(data, "abcde"));
    CHECK(CloseHandle(h));
    CHECK(DeleteFileW(name) && RemoveDirectoryW(dir));
    puts("PASS ole_fill");
    return 0;
}
