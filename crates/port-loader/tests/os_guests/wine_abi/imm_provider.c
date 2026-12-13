/* Isolated guest only. The private guest drive must contain
 * C:\Windows\system32\imefixture.dll built from ime_provider.c. */
#undef _WIN32_WINNT
#include "check.h"
#include <imm.h>
#define USE(module, name)                                                         \
    __typeof__(&name) p##name = (__typeof__(&name))GetProcAddress(module, #name); \
    CHECK(p##name)
static const WCHAR key[] = L"SYSTEM\\CurrentControlSet\\Control\\Keyboard Layouts\\e7a00409";
static const WCHAR file[] = L"imefixture.dll", invalid_file[] = L"..\\imefixture.dll";
static const HKL layout = (HKL)(ULONG_PTR)0xe7a00409;
static BOOL(WINAPI *free_layout)(HKL);
static UINT calls;
static int WINAPI enum_word(LPCWSTR reading, DWORD style, LPCWSTR word, LPVOID param) {
    if (style != 0x12345678 || !reading || !word || wcscmp(reading, L"read") || wcscmp(word, L"\x8a9e") ||
        (UINT_PTR)param != 0x123456789abcdef0ULL || free_layout(layout))
        return 0;
    calls++;
    return 77;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE r = LoadLibraryW(L"advapi32.dll"), i = LoadLibraryW(L"imm32.dll");
    CHECK(r && i);
    USE(r, RegCreateKeyExW);
    USE(r, RegSetValueExW);
    USE(r, RegCloseKey);
    USE(r, RegDeleteKeyW);
    USE(i, ImmIsIME);
    USE(i, ImmGetProperty);
    USE(i, ImmGetRegisterWordStyleA);
    USE(i, ImmGetRegisterWordStyleW);
    USE(i, ImmRegisterWordA);
    USE(i, ImmRegisterWordW);
    USE(i, ImmUnregisterWordA);
    USE(i, ImmUnregisterWordW);
    USE(i, ImmEnumRegisterWordW);
    USE(i, ImmConfigureIMEA);
    USE(i, ImmConfigureIMEW);
    USE(i, ImmGetConversionListA);
    USE(i, ImmGetConversionListW);
    USE(i, ImmEscapeA);
    USE(i, ImmEscapeW);
    BOOL(WINAPI * load_ime)(HKL) = (void *)GetProcAddress(i, "ImmLoadIME");
    free_layout = (void *)GetProcAddress(i, "ImmFreeLayout");
    CHECK(load_ime && free_layout);
    CHECK(!load_ime(layout));
    HKEY k = NULL;
    DWORD disposition = 0;
    CHECK(!pRegCreateKeyExW(HKEY_LOCAL_MACHINE, key, 0, NULL, 0, KEY_READ | KEY_SET_VALUE, NULL, &k,
                            &disposition));
    CHECK(disposition == REG_CREATED_NEW_KEY);
    CHECK(!pRegSetValueExW(k, L"Ime File", 0, REG_SZ, (const BYTE *)invalid_file, sizeof invalid_file));
    CHECK(!load_ime(layout));
    CHECK(!pRegSetValueExW(k, L"Ime File", 0, REG_SZ, (const BYTE *)file, sizeof file));
    CHECK(pImmIsIME(layout));
    CHECK(load_ime(layout) && load_ime(layout));
    CHECK(pImmGetProperty(layout, IGP_CONVERSION) == 0x1d);
    CHECK(pImmGetProperty(layout, IGP_PROPERTY) == 0x90000);
    CHECK(pImmGetRegisterWordStyleW(layout, 0, NULL) == 2);
    STYLEBUFW styles[2];
    CHECK(pImmGetRegisterWordStyleW(layout, 2, styles) == 2);
    CHECK(styles[0].dwStyle == 0x12345678 && !wcscmp(styles[0].szDescription, L"Word"));
    CHECK(styles[1].dwStyle == 0x87654321 && !wcscmp(styles[1].szDescription, L"\x8a9e"));
    BYTE scratch[2 * sizeof(STYLEBUFA) + 2];
    memset(scratch, 0xcc, sizeof scratch);
    CHECK(pImmGetRegisterWordStyleA(layout, 2, (STYLEBUFA *)(scratch + 1)) == 2);
    CHECK(!strcmp((const char *)scratch + 5, "Word"));
    CHECK(!strcmp((const char *)scratch + 5 + sizeof(STYLEBUFA), "\xe8\xaa\x9e"));
    CHECK(scratch[0] == 0xcc && scratch[sizeof scratch - 1] == 0xcc);
    CHECK(!pImmRegisterWordW(layout, L"other", 0x12345678, L"\x8a9e"));
    CHECK(pImmRegisterWordA(layout, "read", 0x12345678, "\xe8\xaa\x9e"));
    CHECK(pImmEnumRegisterWordW(layout, enum_word, NULL, 0, NULL, (void *)0x123456789abcdef0ULL) == 77 &&
          calls == 1);
    CHECK(pImmUnregisterWordW(layout, L"read", 0x12345678, L"\x8a9e"));
    CHECK(pImmRegisterWordW(layout, L"read", 0x12345678, L"\x8a9e"));
    CHECK(pImmUnregisterWordA(layout, "read", 0x12345678, "\xe8\xaa\x9e"));
    REGISTERWORDA a = {"read", "\xe8\xaa\x9e"};
    REGISTERWORDW w = {L"read", L"\x8a9e"};
    CHECK(pImmConfigureIMEA(layout, NULL, IME_CONFIG_REGISTERWORD, &a));
    CHECK(pImmConfigureIMEW(layout, NULL, IME_CONFIG_REGISTERWORD, &w));
    CHECK(!pImmConfigureIMEW(layout, NULL, IME_CONFIG_REGISTERWORD, NULL));
    UINT escape = 0x1006;
    CHECK(pImmEscapeW(layout, NULL, 3, &escape));
    memset(scratch, 0xcc, sizeof scratch);
    CHECK(pImmEscapeA(layout, NULL, 0x1006, scratch + 1) == 0x1234567812345678LL);
    CHECK(!strcmp((const char *)scratch + 1, "Fixture") && scratch[9] == 0xcc);
    CHECK(pImmGetConversionListW(layout, NULL, L"read", NULL, 0, 1) == 40);
    CHECK(pImmGetConversionListA(layout, NULL, "read", NULL, 0, 1) == 38);
    memset(scratch, 0xcc, sizeof scratch);
    CHECK(!pImmGetConversionListA(layout, NULL, "read", (LPCANDIDATELIST)(scratch + 1), 37, 1));
    CHECK(!pImmGetConversionListW(layout, NULL, L"bad", (LPCANDIDATELIST)(scratch + 1), 40, 1));
    CHECK(scratch[0] == 0xcc && scratch[1] == 0xcc);
    CHECK(pImmGetConversionListA(layout, NULL, "read", (LPCANDIDATELIST)(scratch + 1), 38, 1) == 38);
    CHECK(scratch[1] == 38 && scratch[9] == 2 && scratch[13] == 1 && scratch[25] == 32 && scratch[29] == 36);
    CHECK(!strcmp((const char *)scratch + 33, "\xe8\xaa\x9e") && !strcmp((const char *)scratch + 37, "x"));
    CHECK(scratch[39] == 0xcc);
    CHECK(free_layout(layout) && free_layout(layout));
    CHECK(!pRegCloseKey(k) && !pRegDeleteKeyW(HKEY_LOCAL_MACHINE, key));
    CHECK(!pImmIsIME(layout) && !load_ime(layout));
    puts("IME_PROVIDER_OK");
    return 0;
}
