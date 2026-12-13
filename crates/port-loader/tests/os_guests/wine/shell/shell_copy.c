// SHCORE's 32-bit byte count and the fifth Win64 argument of IStream::CopyTo.
#undef _WIN32_WINNT
#define COBJMACROS
#include "check.h"
#include <objidl.h>
typedef HRESULT(WINAPI *Copy)(IStream *, IStream *, DWORD);
typedef IStream *(WINAPI *Create)(const BYTE *, UINT);
static ULONG callbacks;
static HRESULT WINAPI guest_copy(IStream *self, IStream *dest, ULARGE_INTEGER size, ULARGE_INTEGER *read,
                                 ULARGE_INTEGER *sent) {
    if (!self || !dest || !read || !sent || size.QuadPart != 4)
        return E_UNEXPECTED;
    ULONG done = 0;
    HRESULT hr = IStream_Write(dest, "copy", 4, &done);
    read->QuadPart = 4;
    sent->QuadPart = done;
    callbacks++;
    return hr;
}
static HRESULT WINAPI guest_write(IStream *self, const void *data, ULONG n, ULONG *done) {
    if (!self || !data || n != 3 || !done || memcmp(data, "pay", 3))
        return E_UNEXPECTED;
    *done = 0;
    callbacks++;
    return STG_E_MEDIUMFULL;
}
int main(void) {
    HMODULE core = LoadLibraryA("shcore.dll");
    HMODULE shell = LoadLibraryA("shlwapi.dll");
    CHECK(core && shell);
    Copy copy = (void *)GetProcAddress(core, "IStream_Copy");
    Create create = (void *)GetProcAddress(shell, "SHCreateMemStream");
    CHECK(copy && create);
    IStream *src = create((const BYTE *)"payload", 7);
    IStream *dst = create(NULL, 0);
    CHECK(src && dst);
    CHECK(copy(src, NULL, 2) == E_POINTER && copy(NULL, dst, 2) == E_POINTER);
    CHECK(copy(src, dst, 0) == S_OK);
    IStreamVtbl table = {.CopyTo = guest_copy, .Write = guest_write};
    IStream foreign = {.lpVtbl = &table};
    CHECK(copy(&foreign, dst, 4) == S_OK && callbacks == 1);
    CHECK(copy(src, &foreign, 3) == STG_E_MEDIUMFULL && callbacks == 2);
    LARGE_INTEGER start = {0};
    CHECK(IStream_Seek(src, start, STREAM_SEEK_SET, NULL) == S_OK);
    CHECK(copy(src, dst, 5) == S_OK);
    CHECK(FAILED(copy(src, dst, 5)));
    CHECK(IStream_Seek(dst, start, STREAM_SEEK_SET, NULL) == S_OK);
    BYTE buf[13] = {0xab};
    buf[12] = 0xcd;
    ULONG count = 0;
    CHECK(IStream_Read(dst, buf + 1, 11, &count) == S_OK && count == 11);
    CHECK(buf[0] == 0xab && buf[12] == 0xcd && !memcmp(buf + 1, "copypayload", 11));
    CHECK(IStream_Release(src) == 0 && IStream_Release(dst) == 0);
    puts("PASS shell_copy");
    return 0;
}
