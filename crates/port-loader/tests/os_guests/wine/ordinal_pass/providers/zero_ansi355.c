#include <windows.h>
#include <stdio.h>
#include <string.h>

#define CHECK(expr) do { if (!(expr)) { printf("FAIL %d: %s\n", __LINE__, #expr); return 1; } } while (0)
typedef BOOL (WINAPI *InitTables)(const BYTE *, const BYTE *);
typedef BOOL (WINAPI *Convert)(const char *, char *);
typedef BOOL (WINAPI *ConvertBuf)(const char *, char *, DWORD);

int main(void) {
    HMODULE u = LoadLibraryA("user32.dll"), w = LoadLibraryA("win32u.dll");
    InitTables init = (InitTables)(void *)GetProcAddress(w, "NtUserInitAnsiOem");
    Convert to_oem = (Convert)(void *)GetProcAddress(u, "CharToOemA");
    Convert to_ansi = (Convert)(void *)GetProcAddress(u, "OemToCharA");
    ConvertBuf encode = (ConvertBuf)(void *)GetProcAddress(u, "CharToOemBuffA");
    ConvertBuf decode = (ConvertBuf)(void *)GetProcAddress(u, "OemToCharBuffA");
    CHECK(init && to_oem && to_ansi && encode && decode);
    BYTE backing[514], *a = backing + 1, *b = backing + 257;
    for (int i = 0; i < 256; ++i) a[i] = b[i] = (BYTE)i;
    a[0xfe] = 'X';
    b['X'] = 0xfe;
    CHECK(init(a, b));
    memset(backing, 0, sizeof(backing));
    char data[] = {'X', 0, 'X', 'Y', 0};
    CHECK(encode(data, data, 4) && !memcmp(data, "\xfe\0\xfeY", 5));
    CHECK(decode(data, data, 4) && !memcmp(data, "X\0XY", 5));
    CHECK(to_oem(data, data) && !memcmp(data, "\xfe\0XY", 5));
    CHECK(to_ansi(data, data) && !memcmp(data, "X\0XY", 5));
    BYTE *pages = VirtualAlloc(NULL, 0x8000, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    DWORD old;
    CHECK(pages && VirtualProtect(pages + 0x4000, 0x4000, PAGE_NOACCESS, &old));
    CHECK(!init(a, pages + 0x3f01));
    CHECK(!init(NULL, b));
    CHECK(to_ansi("\xfe", data) && !strcmp(data, "X"));
    CHECK(!encode(data, (char *)pages + 0x3fff, 2));
    CHECK(VirtualFree(pages, 0, MEM_RELEASE));
    for (int i = 0; i < 256; ++i) a[i] = (BYTE)i;
    CHECK(init(a, a));
    CHECK(to_oem("X", data) && !strcmp(data, "X"));
    puts("PASS zero_ansi355");
    return 0;
}
