#include "check.h"
#include <stdint.h>
#include <string.h>

typedef const BYTE *(WINAPI *Named)(LPCWSTR, WORD);
typedef const BYTE *(WINAPI *Validate)(LCID *, DWORD);
typedef int (WINAPI *Info)(const BYTE *, DWORD, LPWSTR, int);
typedef const WORD *(WINAPI *Fallback)(const BYTE *);
typedef BOOL (WINAPI *Default)(const BYTE *);
typedef LONG (WINAPI *MapLocale)(BYTE **, LCID *, LARGE_INTEGER *);
typedef LONG (WINAPI *SetDefault)(BYTE, LCID);
typedef LONG (WINAPI *SetUI)(LANGID);
typedef BOOL (WINAPI *UserInfo)(const BYTE *, SIZE_T, LPWSTR, SIZE_T, BOOL);

static DWORD dw(const BYTE *p) {
    DWORD n;
    memcpy(&n, p, sizeof n);
    return n;
}

static const BYTE *ptr(const BYTE *p) {
    const BYTE *v;
    memcpy(&v, p, sizeof v);
    return v;
}

int main(void) {
    HMODULE kb = LoadLibraryW(L"kernelbase.dll");
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(kb && nt);
    Named named = (Named)(void *)GetProcAddress(kb, "GetNamedLocaleHashNode");
    Validate validate = (Validate)(void *)GetProcAddress(kb, "NlsValidateLocale");
    Info info = (Info)(void *)GetProcAddress(kb, "GetLocaleInfoHelper");
    Fallback fallback = (Fallback)(void *)GetProcAddress(kb, "GetFallbackDisplayName");
    Default is_default = (Default)(void *)GetProcAddress(kb, "NlsIsUserDefaultLocale");
    MapLocale map = (MapLocale)(void *)GetProcAddress(nt, "RtlGetLocaleFileMappingAddress");
    SetDefault set_default = (SetDefault)(void *)GetProcAddress(nt, "NtSetDefaultLocale");
    SetUI set_ui = (SetUI)(void *)GetProcAddress(nt, "NtSetDefaultUILanguage");
    UserInfo override = (UserInfo)(void *)GetProcAddress(kb, "GetUserInfo");
    CHECK(set_default && set_ui && override);
    CHECK(named && validate && info && fallback && is_default && map);
    SetLastError(511);
    const BYTE *node = named(L"en-US", 0);
    CHECK(node && GetLastError() == 511 && dw(node) == 0x409);
    BYTE odd[13];
    memcpy(odd + 1, L"EN-us", 12);
    CHECK(named((LPCWSTR)(odd + 1), 1) == node);
    CHECK(named(L"en_US", 0) == node);
    CHECK(named(L"en-US", 2) == node && ptr(node + 0x68) == node);
    CHECK(dw(node + 0x4c) == 0x21);
    BYTE *base = NULL;
    LCID id;
    CHECK(map(&base, &id, NULL) == 0 && base);
    const BYTE *table = base + dw(base + 16);
    const BYTE *row = ptr(node + 0x28);
    const BYTE *pool = ptr(node + 0x30);
    CHECK(row >= table + dw(table + 0x24) && row < table + dw(table + 0x3c));
    CHECK(pool == table + dw(table + 0x40) && ptr(node + 0x40) == pool);
    CHECK(ptr(node + 0x38) == row && dw(node + 0x48) == dw(table + dw(table)));
    CHECK(dw(node + 0x50) == 0x60409 && dw(node + 0x54) == 22);
    CHECK((dw(row + 0xa) & 0xffff) == 0x409 && row[0x7a] == 6 && row[0x7b] == 22);
    CHECK(ptr(node + 8) == pool + 2 + 2 * dw(row));
    CHECK(ptr(node + 0x10) == ptr(node + 8) && ptr(node + 0x20) == ptr(node + 8));
    CHECK(ptr(node + 0x18) == pool + 2 + 2 * dw(row + 0xb8));
    CHECK(!memcmp(ptr(node + 8), L"en-US", 12));
    WCHAR name[85];
    CHECK(info(node, LOCALE_SNAME, name, 85) == 6 && !memcmp(name, L"en-US", 12));
    DWORD off = (GetUserDefaultUILanguage() & 1023) == 9 ? 0xec : 0xf0;
    const WORD *display = fallback(node);
    CHECK(display && *display && (const BYTE *)display == pool + 2 * dw(row + off));
    id = 0x409;
    const BYTE *wine = validate(&id, 0);
    CHECK(wine && wine != node && (dw(wine + 8) & 0xffff) == id);
    CHECK(info(wine, LOCALE_SNAME, name, 85) == 6);
    const BYTE *invariant = named(L"", 0);
    CHECK(invariant && dw(invariant) == LOCALE_INVARIANT);
    CHECK(ptr(invariant + 8) == pool + 2 && ptr(invariant + 0x68) == invariant);
    CHECK(info(invariant, LOCALE_SNAME, name, 85) == 1 && name[0] == 0);
    const BYTE *system = named(L"!x-sys-default-locale", 0);
    CHECK(system && dw(system) == GetSystemDefaultLCID());
    const BYTE *user = named(NULL, 0);
    CHECK(user && is_default(user) && dw(user) == GetUserDefaultLCID());
    CHECK(is_default(node) == (GetUserDefaultLCID() == 0x409));
    CHECK(!is_default(node + 1) && !fallback(node + 1));
    CHECK(!named((LPCWSTR)(uintptr_t)1, 0) && !named(L"not a locale!", 0));
    CHECK(!named(L"en", 0) && !named(L"de-DE_phoneb", 0));
    WCHAR too_long[85];
    for (unsigned i = 0; i < 85; ++i) too_long[i] = 'a';
    CHECK(!named(too_long, 0));
    LCID saved = GetUserDefaultLCID();
    LANGID ui = GetUserDefaultUILanguage();
    const BYTE *de = named(L"de-DE", 0);
    CHECK(de && !set_default(1, 0x407) && !set_ui(0x407));
    CHECK(named(NULL, 0) == de && is_default(de) && !is_default(node));
    CHECK((const BYTE *)fallback(de) == pool + 2 * dw(ptr(de + 0x28) + 0xf0));
    CHECK(SetLocaleInfoW(LOCALE_USER_DEFAULT, LOCALE_SDECIMAL, L","));
    CHECK(override(de, 0xb6, name, 85, TRUE) && name[0] == 1 && name[1] == ',' && !name[2]);
    CHECK(!override(node, 0xb6, name, 85, TRUE));
    CHECK(!set_default(1, saved) && !set_ui(ui) && named(NULL, 0) == user);
    MEMORY_BASIC_INFORMATION mem;
    CHECK(VirtualQuery(de, &mem, sizeof mem) == sizeof mem && mem.Protect == PAGE_READONLY);
    DWORD old;
    if (VirtualProtect((void *)de, 0x70, PAGE_READWRITE, &old)) {
        memset((void *)(de + 0x28), 0xff, 8);
        CHECK(!fallback(de) && !is_default(de) && !info(de, LOCALE_SNAME, name, 85));
        const BYTE *new_de = named(L"de-DE", 0);
        CHECK(new_de && new_de != de && fallback(new_de));
    }
    CHECK(UnmapViewOfFile(base));
    CHECK(!info(node, LOCALE_SNAME, name, 85) && !fallback(node) && !is_default(user));
    const BYTE *fresh = named(L"en-US", 0);
    CHECK(fresh && fresh != node && info(fresh, LOCALE_SNAME, name, 85) == 6);
    CHECK(FreeLibrary(kb));
    puts("PASS zero_named511");
    return 0;
}
