// SHCORE ordinal aliases, shared mappings, typed registry reads and counters.
#undef _WIN32_WINNT
#include "check.h"
#define SLOT(n, type) ((type)(void *)GetProcAddress(core, MAKEINTRESOURCEA(n)))
typedef LONG (WINAPI *counter_fn)(UINT);
typedef LPWSTR (WINAPI *root_fn)(LPWSTR, INT);
typedef BOOL (WINAPI *network_fn)(LPCSTR);
typedef UINT (WINAPI *convert_fn)(UINT, LPCSTR, LPWSTR, INT);
typedef BOOL (WINAPI *guid_fn)(LPCWSTR, GUID *);
typedef HANDLE (WINAPI *alloc_fn)(LPCVOID, DWORD, DWORD);
typedef LPVOID (WINAPI *lock_fn)(HANDLE, DWORD, BOOL);
typedef BOOL (WINAPI *unlock_fn)(LPVOID);
typedef BOOL (WINAPI *free_fn)(HANDLE, DWORD);
typedef LONG (WINAPI *query_fn)(LPCWSTR, LPCWSTR, DWORD, DWORD *, LPVOID, DWORD *);
typedef BOOL (WINAPI *boolean_fn)(LPCWSTR, LPCWSTR, BOOL);
typedef LONG (WINAPI *set_fn)(HKEY, LPCWSTR, LPCWSTR, DWORD, DWORD, LPCVOID, DWORD);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE core = LoadLibraryW(L"shcore.dll");
    HMODULE light = LoadLibraryW(L"shlwapi.dll");
    CHECK(core && light);
    counter_fn count = SLOT(130, counter_fn);
    counter_fn inc = SLOT(131, counter_fn);
    counter_fn dec = SLOT(132, counter_fn);
    CHECK(count && inc && dec && !GetProcAddress(core, "SHGlobalCounterGetValue"));
    LONG n = count(5);
    LONG other = count(6);
    CHECK(inc(5) == n + 1 && count(5) == n + 1 && count(6) == other);
    CHECK(dec(5) == n && count(5) == n);
    SetLastError(0);
    CHECK(!inc(0xffffffff) && GetLastError() == ERROR_INVALID_PARAMETER);
    root_fn root = SLOT(172, root_fn);
    network_fn network = SLOT(171, network_fn);
    convert_fn wide = SLOT(150, convert_fn);
    guid_fn parse = SLOT(200, guid_fn);
    CHECK(root && network && wide && parse && !GetProcAddress(core, "#172"));
    WCHAR path[12] = {0};
    CHECK(root(path, 2) == path && !wcscmp(path, L"C:\\"));
    CHECK(network("\\\\share\\folder") && !network("C:\\"));
    CHECK(wide(1252, "A\x80", path, 12) == 3 && path[1] == 0x20ac && !path[2]);
    GUID id;
    CHECK(parse(L"{11223344-5566-7788-99AA-BBCCDDEEFF00}", &id) && id.Data1 == 0x11223344);
    query_fn query = SLOT(122, query_fn);
    set_fn set = SLOT(121, set_fn);
    boolean_fn boolean = SLOT(123, boolean_fn);
    CHECK(query && set && boolean);
    CHECK((void *)query == (void *)GetProcAddress(core, "SHRegGetValueFromHKCUHKLM"));
    CHECK(!GetProcAddress(core, "SHRegSetValue") && !GetProcAddress(core, "#122"));
    DWORD type = 0x12345678, value = 0xaabbccdd, len = 4;
    LPCWSTR key = L"Software\\OrdinalPass\\Missing-92f817a1";
    CHECK(query(key, L"Test", 0, &type, &value, &len) == ERROR_INVALID_PARAMETER);
    CHECK(type == 0x12345678 && value == 0xaabbccdd && len == 4);
    CHECK(set(NULL, key, NULL, 0x02, REG_DWORD, &value, 4) == ERROR_UNSUPPORTED_TYPE);
    CHECK(boolean(key, L"Test", TRUE) && !boolean(key, L"Test", FALSE));
    CHECK(query(key, L"Test", 0x20000010, &type, &value, &len) == ERROR_FILE_NOT_FOUND);
    CHECK(!value);

    alloc_fn alloc = SLOT(182, alloc_fn);
    lock_fn lock = SLOT(183, lock_fn);
    lock_fn shell_lock = (lock_fn)(void *)GetProcAddress(light, MAKEINTRESOURCEA(510));
    unlock_fn unlock = SLOT(186, unlock_fn);
    free_fn free_shared = SLOT(187, free_fn);
    CHECK(alloc && lock && shell_lock && unlock && free_shared);
    CHECK(!GetProcAddress(light, "SHLockSharedEx") && !GetProcAddress(core, "SHLockSharedEx"));
    DWORD pid = GetCurrentProcessId();
    HANDLE shared = alloc("word", 4, pid);
    CHECK(shared);
    const BYTE *ro = lock(shared, pid, FALSE);
    BYTE *rw = shell_lock(shared, pid, TRUE);
    CHECK(ro && rw && ro != rw && !memcmp(ro, "word", 4));
    MEMORY_BASIC_INFORMATION page;
    CHECK(VirtualQuery(ro, &page, sizeof(page)) == sizeof(page) && page.Protect == PAGE_READONLY);
    CHECK(VirtualQuery(rw, &page, sizeof(page)) == sizeof(page) && page.Protect == PAGE_READWRITE);
    rw[3] = 'k';
    CHECK(free_shared(shared, pid));
    CHECK(!lock(shared, pid, TRUE) && !memcmp(ro, "work", 4));
    CHECK(unlock((LPVOID)ro) && unlock(rw));
    puts("PASS light_core");
    return 0;
}
