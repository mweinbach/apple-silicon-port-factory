#include "check.h"
#include <stdint.h>
#include <string.h>

typedef LONG (WINAPI *MapLocale)(BYTE **, LCID *, LARGE_INTEGER *);
typedef const BYTE *(WINAPI *Calendar)(const void *, DWORD);
typedef const WORD *(WINAPI *Era)(DWORD, const BYTE *, DWORD, DWORD);
typedef const WORD *(WINAPI *Array)(DWORD, const WORD *, DWORD);
typedef const WORD *(WINAPI *Item)(DWORD, const WORD *, const DWORD *, WORD);
typedef void **(WINAPI *Globals)(void);

static DWORD dword(const void *p) {
    DWORD d;
    memcpy(&d, p, sizeof d);
    return d;
}

int main(void) {
    HMODULE kb = LoadLibraryW(L"kernelbase.dll");
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(kb && nt);
    MapLocale map = (MapLocale)(void *)GetProcAddress(nt, "RtlGetLocaleFileMappingAddress");
    Calendar calendar = (Calendar)(void *)GetProcAddress(kb, "GetCalendar");
    Era era = (Era)(void *)GetProcAddress(kb, "GetEraNameCountedString");
    Array array = (Array)(void *)GetProcAddress(kb, "GetPtrCalDataArray");
    Item item = (Item)(void *)GetProcAddress(kb, "GetPtrCalData");
    Globals globals = (Globals)(void *)GetProcAddress(kb, "KernelBaseGetGlobalData");
    CHECK(map && calendar && era && array && item && globals);
    SetLastError(0x507);
    const BYTE *cal = calendar(NULL, 1);
    CHECK(cal && GetLastError() == 0x507);
    BYTE *base = NULL;
    LCID lcid;
    CHECK(map(&base, &lcid, NULL) == 0 && base);
    const BYTE *table = base + dword(base + 16);
    CHECK(cal == table + dword(table + 0x3c));
    CHECK(calendar((void *)(uintptr_t)1, 1) == cal);
    CHECK(!calendar(NULL, 0) && !calendar(NULL, 3) && !calendar(NULL, 0x10001));
    void **data = globals();
    CHECK(data && (uintptr_t)data[1] - (uintptr_t)data[0] == 65536 * 16);
    const WORD *pool = data[0x58 / 8];
    CHECK((const BYTE *)pool == table + dword(table + 0x40));
    MEMORY_BASIC_INFORMATION mem;
    CHECK(VirtualQuery(cal, &mem, sizeof mem) == sizeof mem);
    CHECK(mem.AllocationBase == base && mem.Protect == PAGE_READONLY);
    for (int i = 0; i != 2; ++i) {
        DWORD kind = i ? 0x39 : 4;
        DWORD offset = dword(cal + (i ? 0x30 : 0x10));
        const WORD *a = array(1, pool, offset);
        CHECK(a == pool + offset && *a == 1);
        const DWORD *indices = (const DWORD *)(a + 1);
        const WORD *name = item(1, pool, indices, 1);
        CHECK(name == pool + dword(indices) && *name);
        CHECK(name == era(1, cal, 1, kind));
        WCHAR expected[128];
        int n = GetCalendarInfoW(LOCALE_INVARIANT, 1, kind, expected, 128, NULL);
        CHECK(n == *name + 1 && !memcmp(name + 1, expected, n * sizeof(WCHAR)));
        CHECK(!item(1, pool, indices, 0) && !item(1, pool, indices, 2));
    }
    const WORD *days = array(1, pool, dword(cal + 0x18));
    CHECK(days && *days == 7);
    for (WORD i = 1; i <= 7; ++i) {
        const WORD *day = item(1, pool, (const DWORD *)(days + 1), i);
        CHECK(day && *day && day[*day + 1] == 0);
        CHECK(day == pool + dword(days + 1 + 2 * (i - 1)));
    }
    SetLastError(0x507);
    CHECK(!era(1, cal + 1, 1, 4) && !era(1, cal, 2, 4) && !era(1, cal, 1, 1));
    CHECK(!item(1, pool, (const DWORD *)(uintptr_t)1, 1));
    CHECK(!array(3, pool, 1) && !array(1, NULL, 1) && GetLastError() == 0x507);
    // The caller can edit the global mirror, but cannot redirect an era lookup.
    data[0x58 / 8] = (void *)(uintptr_t)1;
    CHECK(era(1, cal, 1, 4) == pool + dword(pool + dword(cal + 0x10) + 1));
    CHECK(globals()[0x58 / 8] == pool);

    // Replacing the anonymous mapping with a second anonymous view at
    // the same address must invalidate both cached record and pool.
    HANDLE replacement = CreateFileMappingW(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE,
                                             0, (DWORD)mem.RegionSize, NULL);
    CHECK(replacement && UnmapViewOfFile(base));
    BYTE *alias = MapViewOfFileEx(replacement, FILE_MAP_READ, 0, 0, 0, base);
    CHECK(alias == base);
    CHECK(!era(1, cal, 1, 4));
    const BYTE *fresh = calendar(NULL, 1);
    CHECK(fresh && fresh != cal && era(1, fresh, 1, 4));
    CHECK(map(&base, &lcid, NULL) == 0 && base && base != alias);
    table = base + dword(base + 16);
    CHECK(fresh == table + dword(table + 0x3c));
    CHECK(globals()[0x58 / 8] == table + dword(table + 0x40));
    CHECK(UnmapViewOfFile(alias) && CloseHandle(replacement));
    CHECK(FreeLibrary(kb));
    puts("PASS zero_calendar507");
    return 0;
}
