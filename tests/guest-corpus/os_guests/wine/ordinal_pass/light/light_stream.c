#define COBJMACROS
#undef _WIN32_WINNT
#include "check.h"
#include <objidl.h>

#define LOAD(name, type) ((type)(void *)GetProcAddress(core, name))
typedef IStream *(WINAPI *new_fn)(const BYTE *, UINT);
typedef HRESULT (WINAPI *write_fn)(IStream *, LPCWSTR);
typedef HRESULT (WINAPI *read_fn)(IStream *, LPWSTR *);
typedef HRESULT (WINAPI *reset_fn)(IStream *);
typedef HRESULT (WINAPI *size_fn)(IStream *, ULARGE_INTEGER *);
typedef HRESULT (WINAPI *bytes_fn)(IStream *, void *, ULONG);
typedef void (WINAPI *free_fn)(void *);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE core = LoadLibraryW(L"shcore.dll");
    HMODULE ole = LoadLibraryW(L"ole32.dll");
    CHECK(core && ole);
    new_fn create = LOAD("SHCreateMemStream", new_fn);
    write_fn write_text = LOAD("IStream_WriteStr", write_fn);
    read_fn read_text = LOAD("IStream_ReadStr", read_fn);
    reset_fn reset = LOAD("IStream_Reset", reset_fn);
    size_fn size = LOAD("IStream_Size", size_fn);
    bytes_fn read_bytes = LOAD("IStream_Read", bytes_fn);
    free_fn release = (free_fn)(void *)GetProcAddress(ole, "CoTaskMemFree");
    CHECK(create && write_text && read_text && reset && size && read_bytes && release);

    IStream *stream = create(NULL, 0);
    WCHAR text[] = { 'A', 0xd83d, 0xde80, 0 };
    CHECK(stream && write_text(stream, text) == S_OK);
    CHECK(write_text(stream, L"") == S_OK);
    ULARGE_INTEGER count;
    CHECK(size(stream, &count) == S_OK && count.QuadPart == 10);
    const BYTE wire[] = {3, 0, 'A', 0, 0x3d, 0xd8, 0x80, 0xde, 0, 0};
    BYTE bytes[sizeof(wire)] = {0};
    CHECK(reset(stream) == S_OK && read_bytes(stream, bytes, sizeof(bytes)) == S_OK);
    CHECK(!memcmp(bytes, wire, sizeof(wire)));
    CHECK(reset(stream) == S_OK);
    LPWSTR out = NULL;
    CHECK(read_text(stream, &out) == S_OK && out && !wcscmp(text, out));
    release(out);
    CHECK(read_text(stream, &out) == S_OK && out && !out[0]);
    release(out);
    out = (LPWSTR)(uintptr_t)1;
    CHECK(FAILED(read_text(stream, &out)) && !out);
    CHECK(!IStream_Release(stream));

    stream = create(wire, 7);
    CHECK(stream);
    out = (LPWSTR)(uintptr_t)1;
    CHECK(FAILED(read_text(stream, &out)) && !out);
    CHECK(!IStream_Release(stream));
    puts("PASS light_stream");
    return 0;
}
