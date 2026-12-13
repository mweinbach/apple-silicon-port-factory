// Guest-scoped NLS configuration, read-only mapped data and RTL conversions.
#undef _WIN32_WINNT
#include "check.h"

#define NT(ret, name, ...) \
    ret (WINAPI *p##name)(__VA_ARGS__) = (void *)GetProcAddress(nt, #name); \
    CHECK(p##name != NULL)
#define K(ret, name, ...) \
    ret (WINAPI *p##name)(__VA_ARGS__) = (void *)GetProcAddress(kernel, #name); \
    CHECK(p##name != NULL)

static DWORD get32(const void *src) {
    DWORD n;
    memcpy(&n, src, sizeof(n));
    return n;
}

static int locale_views(HMODULE nt, HMODULE kernel) {
    NT(LONG, NtSetDefaultLocale, BYTE, LCID);
    NT(LONG, NtSetDefaultUILanguage, LANGID);
    NT(LONG, NtQueryDefaultLocale, BYTE, LCID *);
    NT(LONG, NtQueryDefaultUILanguage, LANGID *);
    NT(LONG, NtQueryInstallUILanguage, LANGID *);
    NT(LONG, NtInitializeNlsFiles, BYTE **, LCID *, LARGE_INTEGER *);
    NT(LONG, RtlGetLocaleFileMappingAddress, BYTE **, LCID *, LARGE_INTEGER *);
    NT(LONG, NtUnmapViewOfSection, HANDLE, void *);
    K(LCID, GetUserDefaultLCID, void);
    K(LCID, GetSystemDefaultLCID, void);
    K(LANGID, GetUserDefaultUILanguage, void);
    K(LANGID, GetSystemDefaultUILanguage, void);
    K(SIZE_T, VirtualQuery, LPCVOID, PMEMORY_BASIC_INFORMATION, SIZE_T);

    LCID user = pGetUserDefaultLCID(), system = pGetSystemDefaultLCID();
    LANGID ui = pGetUserDefaultUILanguage(), lang;
    LCID id;
    BYTE *base = (BYTE *)0x1234, *other;
    LARGE_INTEGER reserved;
    reserved.QuadPart = 0x123456789abcdef;
    CHECK(pNtInitializeNlsFiles(&base, NULL, &reserved) == (LONG)0xc0000005);
    CHECK(base == (BYTE *)0x1234 && reserved.QuadPart == 0x123456789abcdef);
    CHECK(!pRtlGetLocaleFileMappingAddress(&base, &id, &reserved));
    CHECK(base && id == system && reserved.QuadPart == 0x123456789abcdef);
    MEMORY_BASIC_INFORMATION mem;
    CHECK(pVirtualQuery(base, &mem, sizeof(mem)) == sizeof(mem));
    CHECK(mem.Protect == PAGE_READONLY && mem.Type == MEM_MAPPED);
    DWORD offset = get32(base + 16);
    CHECK(offset >= 32 && offset + 76 < mem.RegionSize);
    CHECK(!memcmp(base + offset + 12, "NSDS", 4));
    CHECK(!pNtSetDefaultLocale(2, 0x10407));
    CHECK(!pNtSetDefaultLocale(0, 0x411));
    CHECK(!pNtSetDefaultUILanguage(0x40c));
    CHECK(!pNtQueryDefaultLocale(TRUE, &id) && id == 0x10407 && pGetUserDefaultLCID() == id);
    CHECK(!pNtQueryDefaultLocale(FALSE, &id) && id == 0x411 && pGetSystemDefaultLCID() == id);
    CHECK(!pNtQueryDefaultUILanguage(&lang) && lang == 0x40c && pGetUserDefaultUILanguage() == lang);
    CHECK(!pNtQueryInstallUILanguage(&lang) && lang == 0x411 && pGetSystemDefaultUILanguage() == lang);
    CHECK(!pRtlGetLocaleFileMappingAddress(&other, &id, NULL) && other == base && id == system);
    CHECK(!pNtInitializeNlsFiles(&other, &id, &reserved) && other != base && id == 0x411);
    CHECK(!memcmp(base, other, 32) && reserved.QuadPart == 0x123456789abcdef);
    CHECK(!pNtUnmapViewOfSection((HANDLE)-1, other));
    CHECK(!pNtSetDefaultLocale(TRUE, user));
    CHECK(!pNtSetDefaultLocale(FALSE, system));
    CHECK(!pNtSetDefaultUILanguage(ui));
    return 0;
}

static int page_views(HMODULE nt, HMODULE kernel) {
    NT(LONG, NtGetNlsSectionPtr, DWORD, DWORD, void *, void **, SIZE_T *);
    NT(LONG, NtUnmapViewOfSection, HANDLE, void *);
    NT(void, RtlInitNlsTables, const void *, const void *, const void *, void *);
    NT(void, RtlResetRtlTranslations, const void *);
    NT(LONG, RtlMultiByteToUnicodeN, WCHAR *, DWORD, DWORD *, const BYTE *, DWORD);
    NT(LONG, RtlOemToUnicodeN, WCHAR *, DWORD, DWORD *, const BYTE *, DWORD);
    NT(LONG, RtlUnicodeToOemN, BYTE *, DWORD, DWORD *, const WCHAR *, DWORD);
    NT(LONG, RtlUTF8ToUnicodeN, WCHAR *, DWORD, DWORD *, const BYTE *, DWORD);
    NT(WCHAR, RtlUpcaseUnicodeChar, WCHAR);
    NT(WCHAR, RtlDowncaseUnicodeChar, WCHAR);
    K(void, SetLastError, DWORD);
    K(DWORD, GetLastError, void);

    const volatile WORD *acp = (void *)GetProcAddress(nt, "NlsAnsiCodePage");
    const volatile BYTE *ansi_dbcs = (void *)GetProcAddress(nt, "NlsMbCodePageTag");
    const volatile BYTE *oem_dbcs = (void *)GetProcAddress(nt, "NlsMbOemCodePageTag");
    CHECK(acp && ansi_dbcs && oem_dbcs);
    BYTE raw[18], table[146], output[8];
    memset(raw, 0xcc, sizeof(raw));
    memset(table, 0xa5, sizeof(table));
    memset(output, 0xcc, sizeof(output));
    void **addr = (void **)(raw + 1);
    SIZE_T *len = (SIZE_T *)(raw + 9);
    CHECK(pNtGetNlsSectionPtr(9, 1, NULL, addr, len) == (LONG)0xc00000ef);
    CHECK(pNtGetNlsSectionPtr(10, 1, NULL, addr, len) == (LONG)0xc0000001);
    CHECK(pNtGetNlsSectionPtr(12, 3, NULL, addr, len) == (LONG)0xc0000034);
    CHECK(pNtGetNlsSectionPtr(11, 1252, NULL, addr, NULL) == (LONG)0xc0000005);
    for (unsigned i = 0; i < sizeof(raw); ++i) CHECK(raw[i] == 0xcc);
    pSetLastError(0x2357);
    CHECK(!pNtGetNlsSectionPtr(11, 1252, NULL, addr, len));
    CHECK(pGetLastError() == 0x2357 && raw[0] == 0xcc && raw[17] == 0xcc);
    void *ansi, *oem, *cases;
    SIZE_T size;
    memcpy(&ansi, addr, 8);
    memcpy(&size, len, 8);
    CHECK(ansi && size >= 65536 && !(size & 4095));
    CHECK(!pNtGetNlsSectionPtr(11, 932, NULL, &oem, &size) && oem && size >= 131072);
    CHECK(!pNtGetNlsSectionPtr(10, 0, NULL, &cases, &size) && cases && size >= 1024);
    pRtlInitNlsTables(ansi, oem, cases, table + 1);
    CHECK(table[0] == 0xa5 && table[145] == 0xa5);
    pRtlResetRtlTranslations(table + 1);
    CHECK(*acp == 1252 && !*ansi_dbcs && *oem_dbcs == 1);
    CHECK(!pNtUnmapViewOfSection((HANDLE)-1, ansi));
    CHECK(!pNtUnmapViewOfSection((HANDLE)-1, oem));
    CHECK(!pNtUnmapViewOfSection((HANDLE)-1, cases));
    memset(table + 1, 0, 144);
    pRtlResetRtlTranslations(table + 1);
    CHECK(*acp == 1252 && !*ansi_dbcs && *oem_dbcs == 1);
    BYTE euro[] = {0x80}, utf8[] = {0xe2, 0x82, 0xac}, kana[] = {0x82, 0xa0};
    WCHAR *wide = (WCHAR *)(output + 1);
    DWORD n;
    CHECK(!pRtlMultiByteToUnicodeN(wide, 3, &n, euro, 1) && n == 2);
    CHECK(!memcmp(output, "\xcc\xac\x20\xcc", 4));
    CHECK(!pRtlUTF8ToUnicodeN(wide, 3, &n, utf8, 3) && n == 2);
    CHECK(!memcmp(output, "\xcc\xac\x20\xcc", 4));
    CHECK(!pRtlOemToUnicodeN(wide, 3, &n, kana, 2) && n == 2);
    CHECK(!memcmp(output, "\xcc\x42\x30\xcc", 4));
    CHECK(!pRtlUnicodeToOemN(output + 4, 1, &n, wide, 2) && n == 0 && output[4] == 0xcc);
    CHECK(!pRtlUnicodeToOemN(output + 4, 2, &n, wide, 2) && n == 2);
    CHECK(!memcmp(output + 4, "\x82\xa0\xcc", 3));
    CHECK(pRtlUpcaseUnicodeChar(0xe9) == 0xc9 && pRtlDowncaseUnicodeChar(0xc9) == 0xe9);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE nt = LoadLibraryW(L"ntdll.dll"), kernel = LoadLibraryW(L"kernel32.dll");
    CHECK(nt && kernel);
    CHECK(!locale_views(nt, kernel));
    CHECK(!page_views(nt, kernel));
    puts("PASS theme_nls");
    return 0;
}
