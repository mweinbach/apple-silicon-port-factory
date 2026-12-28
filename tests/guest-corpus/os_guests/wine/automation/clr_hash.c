// Deprecated StrongName.h helpers. Pure data digests, no managed code load.
#undef _WIN32_WINNT
#include "check.h"
typedef HRESULT(WINAPI *Blob)(const BYTE *, DWORD, UINT *, BYTE *, DWORD, DWORD *);
typedef HRESULT(WINAPI *Handle)(HANDLE, UINT *, BYTE *, DWORD, DWORD *);
typedef HRESULT(WINAPI *Name)(const char *, UINT *, BYTE *, DWORD, DWORD *);
typedef HRESULT(WINAPI *Wide)(const WCHAR *, UINT *, BYTE *, DWORD, DWORD *);
typedef BOOLEAN(WINAPI *Size)(ULONG, DWORD *);
typedef HRESULT(WINAPI *Last)(void);
static BYTE body[1048576 + 3];
static const BYTE abc[] = {0xa9, 0x99, 0x3e, 0x36, 0x47, 0x06, 0x81, 0x6a, 0xba, 0x3e,
                           0x25, 0x71, 0x78, 0x50, 0xc2, 0x6c, 0x9c, 0xd0, 0xd8, 0x9d};
static const BYTE expected[] = {0xac, 0xa6, 0xf4, 0xd8, 0x1a, 0x88, 0x3,  0xd,  0xc3, 0xe4, 0xb9,
                                0x99, 0x88, 0x44, 0x9b, 0xa2, 0x94, 0x38, 0x85, 0xa5, 0x6a, 0x5e,
                                0xbd, 0xa5, 0xbe, 0x27, 0x5f, 0x64, 0x14, 0x96, 0x77, 0xfe};
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE dll = LoadLibraryA("mscoree.dll");
    CHECK(dll);
    Blob blob = (Blob)GetProcAddress(dll, "GetHashFromBlob");
    Name narrow = (Name)GetProcAddress(dll, "GetHashFromFile");
    Wide wide = (Wide)GetProcAddress(dll, "GetHashFromFileW");
    Handle handle = (Handle)GetProcAddress(dll, "GetHashFromHandle");
    Size size = (Size)GetProcAddress(dll, "StrongNameHashSize");
    Last last = (Last)GetProcAddress(dll, "StrongNameErrorInfo");
    CHECK(blob && narrow && wide && handle && size && last);
    DWORD n = 0;
    CHECK(!size(0xdead, &n) && (DWORD)last() == 0x80090008u);
    CHECK(size(0x800c, &n) && n == 32);
    UINT alg = 0;
    BYTE output[66];
    memset(output, 0x55, sizeof(output));
    CHECK(blob((const BYTE *)"abc", 3, &alg, output + 1, 19, &n) ==
          HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER));
    CHECK(n == 20 && output[1] == 0x55 && alg == 0x8004);
    CHECK(blob((const BYTE *)"abc", 3, &alg, output + 1, 20, &n) == S_OK && n == 20);
    CHECK(!memcmp(output + 1, abc, 20) && output[0] == 0x55 && output[21] == 0x55);
    const char *filename = "C:\\clr_hash_probe\\fixture.dat";
    const WCHAR *dir = L"C:\\clr_hash_probe", *name = L"C:\\clr_hash_probe\\fixture.dat";
    CHECK(CreateDirectoryW(dir, NULL));
    HANDLE file = CreateFileW(name, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(file != INVALID_HANDLE_VALUE);
    for (unsigned i = 0; i < sizeof(body); i++)
        body[i] = (BYTE)(i % 251);
    CHECK(WriteFile(file, body, sizeof(body), &n, NULL) && n == sizeof(body));
    CHECK(CloseHandle(file));
    alg = 0x800c;
    CHECK(blob(body, sizeof(body), &alg, output, 64, &n) == S_OK && n == 32 && !memcmp(output, expected, 32));
    memset(output, 0, sizeof(output));
    CHECK(narrow(filename, &alg, output, 64, &n) == S_OK && n == 32 && !memcmp(output, expected, 32));
    memset(output, 0, sizeof(output));
    CHECK(wide(name, &alg, output, 64, &n) == S_OK && !memcmp(output, expected, 32));
    file = CreateFileW(name, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(file != INVALID_HANDLE_VALUE);
    LARGE_INTEGER cursor = {.QuadPart = 3};
    CHECK(SetFilePointerEx(file, cursor, NULL, FILE_BEGIN));
    memset(output, 0, sizeof(output));
    CHECK(handle(file, &alg, output, 64, &n) == S_OK && !memcmp(output, expected, 32));
    cursor.QuadPart = 0;
    CHECK(SetFilePointerEx(file, cursor, &cursor, FILE_CURRENT) && cursor.QuadPart == 3);
    CHECK(CloseHandle(file));
    CHECK(DeleteFileW(name) && RemoveDirectoryW(dir));
    CHECK(FAILED(wide(name, &alg, output, 64, &n)));
    puts("PASS clr_hash");
    return 0;
}
