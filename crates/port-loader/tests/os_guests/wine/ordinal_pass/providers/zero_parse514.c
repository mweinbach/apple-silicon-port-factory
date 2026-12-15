#include "check.h"
#include <string.h>

// Sechost 26100.863 RVA 5e430. Both counted descriptors borrow their
// contents from the mutable name. No account or logon is involved.
typedef struct { WORD len, cap; DWORD pad; WCHAR *buffer; } Text;
typedef LONG (WINAPI *Parse)(WCHAR *, Text *, Text *, DWORD *);
#define BAD_NAME ((LONG)0xc0000062)
#define BAD_ADDRESS ((LONG)0xc0000005)

int main(void) {
    HMODULE mod = LoadLibraryW(L"sechost.dll");
    CHECK(mod);
    Parse parse = (Parse)(void *)GetProcAddress(mod, "CredParseUserNameWithType");
    CHECK(parse && sizeof(Text) == 16);
    BYTE raw[sizeof(L"one\\two\\user@lab") + 2];
    BYTE out[38];
    memset(raw, 0xa5, sizeof raw);
    memset(out, 0xaa, sizeof out);
    WCHAR *input = (WCHAR *)(void *)(raw + 1);
    memcpy(input, L"one\\two\\user@lab", sizeof raw - 2);
    SetLastError(514);
    CHECK(parse(input, (Text *)(void *)(out + 1), (Text *)(void *)(out + 17),
                (DWORD *)(void *)(out + 33)) == 0);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    Text user, domain;
    DWORD kind;
    memcpy(&user, out + 1, 16);
    memcpy(&domain, out + 17, 16);
    memcpy(&kind, out + 33, 4);
    CHECK(kind == 2 && user.buffer == input + 8 && domain.buffer == input);
    CHECK(user.len == 16 && user.cap == 18 && !user.pad);
    CHECK(domain.len == 14 && domain.cap == 16 && !domain.pad);
    CHECK(!memcmp(input, L"one\\two\0user@lab", sizeof raw - 2));
    CHECK(raw[0] == 0xa5 && raw[sizeof raw - 1] == 0xa5 && out[0] == 0xaa && out[37] == 0xaa);

    WCHAR upn[] = L"name@lab";
    CHECK(!parse(upn, &user, &domain, &kind) && kind == 1);
    CHECK(user.len == 16 && user.buffer == upn && upn[4] == '@');
    CHECK(!domain.len && !domain.cap && !domain.buffer);
    WCHAR short_name[] = L"guest";
    CHECK(!parse(short_name, NULL, NULL, &kind) && kind == 4);
    WCHAR empty_user[] = L"lab\\";
    CHECK(!parse(empty_user, &user, NULL, &kind) && kind == 2);
    CHECK(!user.len && user.cap == 2 && user.buffer == empty_user + 4);
    WCHAR long_name[515];
    for (int i = 0; i < 514; ++i) long_name[i] = 'x';
    long_name[514] = 0;
    CHECK(parse(long_name, NULL, NULL, &kind) == BAD_NAME);
    long_name[513] = 0;
    long_name[256] = '@';
    CHECK(!parse(long_name, &user, NULL, &kind) && kind == 1 && user.len == 1026);
    long_name[256] = 'x';
    long_name[257] = 0;
    CHECK(parse(long_name, NULL, NULL, &kind) == BAD_NAME);
    long_name[256] = 0;
    CHECK(!parse(long_name, NULL, NULL, &kind) && kind == 4);
    SetLastError(515);
    CHECK(parse(NULL, NULL, NULL, &kind) == BAD_NAME && GetLastError() == 515);
    CHECK(parse(L"", NULL, NULL, &kind) == BAD_NAME && kind == 4);
    CHECK(parse(L"@@opaque", NULL, NULL, &kind) == (LONG)0xc00000bb && kind == 4);
    BYTE *pages = VirtualAlloc(NULL, 0x8000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pages);
    DWORD old;
    CHECK(VirtualProtect(pages + 0x4000, 0x4000, PAGE_NOACCESS, &old));
    WCHAR split[] = L"a\\b";
    CHECK(parse(split, &user, (Text *)(void *)(pages + 0x3ff8), &kind) == BAD_ADDRESS);
    CHECK(split[1] == '\\' && kind == 4 && user.len == 1026);
    memcpy(pages, split, sizeof split);
    CHECK(VirtualProtect(pages, 0x4000, PAGE_READONLY, &old));
    CHECK(parse((WCHAR *)(void *)pages, NULL, NULL, &kind) == BAD_ADDRESS && kind == 4);
    CHECK(VirtualFree(pages, 0, MEM_RELEASE));
    CHECK(FreeLibrary(mod));
    puts("PASS zero_parse514");
    return 0;
}
