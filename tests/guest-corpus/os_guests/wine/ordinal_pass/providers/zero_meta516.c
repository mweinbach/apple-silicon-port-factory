#include "check.h"
#include <stdint.h>
#include <string.h>

// Win11 AMD64 internal record: the public 80-byte record plus 8 bytes.
typedef struct {
    void *key;
    DWORD flags, len;
    BYTE *value;
} Attr;
typedef struct {
    DWORD flags, type;
    void *target, *comment;
    FILETIME time;
    DWORD len;
    void *blob;
    DWORD persist, count;
    Attr *attrs;
    void *alias, *user;
    DWORD extra, pad;
} Meta;
typedef DWORD (WINAPI *Size)(DWORD, const Meta *);
typedef DWORD (WINAPI *Convert)(DWORD, DWORD, const Meta *, Meta **);
typedef void (WINAPI *Release)(void *);

int main(void) {
    HMODULE dll = LoadLibraryA("sechost.dll");
    CHECK(dll && sizeof(Meta) == 88 && sizeof(Attr) == 24);
    Size size = (Size)(void *)GetProcAddress(dll, "CredpConvertOneCredentialSize");
    Convert convert = (Convert)(void *)GetProcAddress(dll, "CredpConvertCredential");
    Release release = (Release)(void *)GetProcAddress(dll, "CredFree");
    CHECK(size && convert && release);
    BYTE value[] = {7, 8, 9};
    Attr attrs[] = {{"tag", 0x41, 3, value}, {"id", 0, 0, (BYTE *)(uintptr_t)1}};
    Meta in = {1, 1, "box", "", {123, 456}, 0, (void *)(uintptr_t)1,
               1, 2, attrs, "test", NULL, 0xdead, 0xdead};
    BYTE odd[89], out[10];
    memcpy(odd + 1, &in, 88);
    memset(out, 0x7b, sizeof out);
    const Meta *p = (const Meta *)(void *)(odd + 1);
    SetLastError(516);
    // 88 + 48 + 8 + (4+1+5+4+3)*2 = 178, rounded up to 184.
    CHECK(size(2, p) == 184);
    CHECK(!convert(2, 0, p, (Meta **)(void *)(out + 1)) && GetLastError() == 516);
    Meta *wide, *a, *dup;
    memcpy(&wide, out + 1, 8);
    CHECK(out[0] == 0x7b && out[9] == 0x7b && wide && LocalSize(wide) >= 184);
    CHECK(wide->type == 1 && wide->flags == 1 && wide->persist == 1 && wide->count == 2);
    CHECK(!wide->blob && !wide->len && !wide->extra && !wide->pad);
    CHECK(wide->time.dwLowDateTime == 123 && wide->time.dwHighDateTime == 456);
    CHECK(wide->attrs == (Attr *)(wide + 1) && wide->attrs[0].value == (BYTE *)wide + 136);
    CHECK(!wide->attrs[1].value && wide->attrs[0].flags == 0x41 && wide->attrs[0].len == 3);
    CHECK(!memcmp(wide->attrs[0].value, "\7\10\11\0\0\0\0\0", 8));
    CHECK(wide->target == (BYTE *)wide + 144 && wide->comment == (BYTE *)wide + 152);
    CHECK(wide->alias == (BYTE *)wide + 154 && !wide->user);
    CHECK(wide->attrs[0].key == (BYTE *)wide + 164 && wide->attrs[1].key == (BYTE *)wide + 172);
    CHECK(!memcmp(wide->target, L"box\0\0test\0tag\0id", 34));
    CHECK(size(3, wide) == 184 && !convert(3, 1, wide, &dup));
    release(wide);
    CHECK(size(1, dup) == 168 && !convert(1, 2, dup, &a));
    CHECK(!LocalFree(dup));
    CHECK(!memcmp(a->target, "box\0\0test\0tag\0id", 17));
    CHECK(a->attrs[0].value[2] == 9);
    release(a);
    a = (Meta *)(uintptr_t)1;
    CHECK(convert(2, 0, NULL, &a) == ERROR_INVALID_PARAMETER && a == (Meta *)(uintptr_t)1);
    in.count = 0xffffffff;
    CHECK(!size(2, &in) && convert(2, 0, &in, &a) == 534 && a == (Meta *)(uintptr_t)1);
    in.count = 1;
    in.len = 16;
    CHECK(!size(2, &in) && convert(2, 0, &in, &a) == ERROR_NOT_SUPPORTED);
    in.len = 0;
    attrs[0].value = (BYTE *)(uintptr_t)1;
    CHECK(convert(2, 0, &in, &a) == ERROR_INVALID_PARAMETER);
    CHECK(FreeLibrary(dll));
    puts("PASS zero_meta516");
    return 0;
}
