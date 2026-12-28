#include "check.h"
#include <stdint.h>
#include <string.h>

// AMD64 CREDENTIAL_TARGET_INFORMATIONA/W. The result owns one LocalAlloc block.
typedef struct {
    void *names[7];
    DWORD flags, count;
    DWORD *types;
} Target;
typedef DWORD (WINAPI *Convert)(DWORD, const Target *, Target **, DWORD *);

int main(void) {
    HMODULE dll = LoadLibraryA("sechost.dll");
    CHECK(dll && sizeof(Target) == 72);
    Convert convert = (Convert)(void *)GetProcAddress(dll, "CredpConvertTargetInfo");
    CHECK(convert);
    DWORD types[] = { 1, 3 };
    WCHAR host[] = L"node";
    Target input = {{host, NULL, L"", NULL, NULL, L"lab", L"pkg"}, 0x21, 2, types};
    BYTE raw[73], outputs[14];
    memcpy(raw + 1, &input, 72);
    memset(outputs, 0x5a, sizeof outputs);
    SetLastError(515);
    CHECK(!convert(1, (const Target *)(void *)(raw + 1), (Target **)(void *)(outputs + 1),
                   (DWORD *)(void *)(outputs + 9)));
    CHECK(GetLastError() == 515 && outputs[0] == 0x5a && outputs[13] == 0x5a);
    DWORD bytes;
    Target *a, *w, *copy;
    memcpy(&a, outputs + 1, 8);
    memcpy(&bytes, outputs + 9, 4);
    CHECK(a && bytes == 94 && LocalSize(a) >= bytes);
    CHECK(a->types == (DWORD *)(a + 1) && a->count == 2 && a->flags == 0x21);
    CHECK(a->names[0] == (BYTE *)a + 80 && !a->names[1] && a->names[2] == (BYTE *)a + 85);
    CHECK(a->names[6] == (BYTE *)a + 90 && !memcmp(a->names[0], "node\0\0lab\0pkg", 14));
    host[0] = 'X';
    types[1] = 9;
    CHECK(!convert(2, a, &w, &bytes) && w && bytes == 108);
    CHECK(!LocalFree(a));
    CHECK(w->types[1] == 3 && w->names[2] == (BYTE *)w + 90);
    CHECK(!memcmp(w->names[0], L"node\0\0lab\0pkg", 28));
    CHECK(!convert(3, w, &copy, NULL) && copy && copy != w);
    CHECK(!LocalFree(w));
    CHECK(copy->types == (DWORD *)(copy + 1) && copy->types[1] == 3);
    CHECK(copy->names[5] == (BYTE *)copy + 92 && !memcmp(copy->names[5], L"lab", 8));
    CHECK(!LocalFree(copy));
    input.count = 0;
    input.types = (DWORD *)(uintptr_t)1;
    CHECK(!convert(3, &input, &copy, &bytes) && bytes == 100 && !copy->types);
    CHECK(copy->names[0] == copy + 1 && !memcmp(copy->names[0], L"Xode", 10));
    CHECK(!LocalFree(copy));
    bytes = 0xfeed;
    CHECK(convert(3, NULL, &copy, &bytes) == ERROR_INVALID_PARAMETER && !copy && bytes == 0xfeed);
    input.count = 2;
    CHECK(convert(3, &input, &copy, &bytes) == ERROR_INVALID_PARAMETER && !copy);
    input.count = 0xffffffff;
    CHECK(convert(3, &input, &copy, NULL) == ERROR_INVALID_PARAMETER && !copy);
    input.count = 0;
    CHECK(convert(3, &input, &copy, (DWORD *)(uintptr_t)1) == ERROR_INVALID_PARAMETER && !copy);
    CHECK(convert(3, &input, NULL, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(FreeLibrary(dll));
    puts("PASS zero_target515");
    return 0;
}
