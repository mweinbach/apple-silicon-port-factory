#undef _WIN32_WINNT
#include "check.h"

#define BIND(var, ret, symbol, ...)                                                                     \
    ret(WINAPI *var)(__VA_ARGS__) = (ret(WINAPI *)(__VA_ARGS__))(void *)GetProcAddress(ntdll, #symbol); \
    CHECK(var)
#define INVALID ((LONG)0xc000000d)
#define ACCESS ((LONG)0xc0000005)
#define DENIED ((LONG)0xc0000022)
#define BAD_HANDLE ((LONG)0xc0000008)
#define BAD_SIZE ((LONG)0xc000001f)
#define BAD_ALIGNMENT ((LONG)0xc0000220)
#define NOT_VIEW ((LONG)0xc0000019)
#define UNSUPPORTED ((LONG)0xc00000bb)
#define COLLISION ((LONG)0xc0000035)
#define EXISTS ((LONG)0x40000000)
#define ALL_MASK 0xf001fu

typedef struct {
    USHORT len, max;
    const WCHAR *text;
} counted;
typedef struct {
    ULONG length;
    HANDLE root;
    counted *name;
    ULONG flags;
    void *security;
    void *qos;
} attrs;
_Static_assert(sizeof(counted) == 16 && sizeof(attrs) == 48, "x64 OBJECT_ATTRIBUTES");

static uintptr_t word(const BYTE *p) {
    uintptr_t n;
    memcpy(&n, p, 8);
    return n;
}
static void write_word(BYTE *p, uintptr_t n) {
    memcpy(p, &n, 8);
}

int main(void) {
    HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
    CHECK(ntdll);
    BIND(create, LONG, NtCreateSectionEx, HANDLE *, ULONG, const attrs *, const LONGLONG *, ULONG, ULONG,
         HANDLE, const void *, ULONG);
    BIND(map, LONG, NtMapViewOfSectionEx, HANDLE, HANDLE, void **, const LONGLONG *, SIZE_T *, ULONG, ULONG,
         const void *, ULONG);
    BIND(unmap, LONG, NtUnmapViewOfSectionEx, HANDLE, const void *, ULONG);
    BIND(close_nt, LONG, NtClose, HANDLE);

    static const WCHAR path[] = L"\\BaseNamedObjects\\NtPrivateSectionProbe";
    counted name = {sizeof(path) - 2, sizeof(path), path};
    attrs oa = {sizeof(oa), NULL, &name, 2, NULL, NULL};
    BYTE buf[42];
    memset(buf, 0xac, sizeof(buf));
    HANDLE *h = (HANDLE *)(buf + 1);
    LONGLONG *cap = (LONGLONG *)(buf + 9);
    void **at = (void **)(buf + 17);
    SIZE_T *len = (SIZE_T *)(buf + 25);
    LONGLONG *offset = (LONGLONG *)(buf + 33);
    write_word(buf + 9, 0x10003);
    HANDLE proc = GetCurrentProcess();
    SetLastError(0x1234567);
    CHECK(create(h, ALL_MASK, NULL, cap, PAGE_READWRITE, SEC_COMMIT, NULL, NULL, 1) == INVALID);
    CHECK(create(h, ALL_MASK, NULL, cap, PAGE_READWRITE, SEC_RESERVE, NULL, NULL, 0) == UNSUPPORTED);
    CHECK(create(h, ALL_MASK, NULL, (const LONGLONG *)1, PAGE_READWRITE, SEC_COMMIT, NULL, NULL, 0) ==
          ACCESS);
    CHECK(create(h, ALL_MASK, &oa, cap, PAGE_READWRITE, SEC_COMMIT, NULL, NULL, 0) == 0);
    HANDLE section = (HANDLE)word(buf + 1);
    CHECK(section && GetLastError() == 0x1234567);
    DWORD flags = 0;
    CHECK(GetHandleInformation(section, &flags) && (flags & HANDLE_FLAG_INHERIT));
    CHECK(create(h, SECTION_MAP_READ, &oa, cap, PAGE_READWRITE, SEC_COMMIT, NULL, NULL, 0) == COLLISION);
    oa.flags = 0x80;
    CHECK(create(h, SECTION_MAP_READ, &oa, cap, PAGE_READWRITE, SEC_COMMIT, NULL, NULL, 0) == EXISTS);
    HANDLE ro = (HANDLE)word(buf + 1);
    CHECK(ro && ro != section);

    write_word(buf + 17, 0);
    write_word(buf + 25, 0);
    write_word(buf + 33, 1);
    CHECK(map(section, proc, at, offset, len, 0, PAGE_READWRITE, NULL, 0) == BAD_ALIGNMENT);
    write_word(buf + 33, 0x20000);
    CHECK(map(section, proc, at, offset, len, 0, PAGE_READWRITE, NULL, 0) == BAD_SIZE);
    write_word(buf + 33, 0);
    CHECK(map(ro, proc, at, offset, len, 0, PAGE_READWRITE, NULL, 0) == DENIED);
    CHECK(map(section, proc, at, offset, len, 0, PAGE_READWRITE, NULL, 1) == INVALID);
    CHECK(map(section, proc, at, offset, len, 0, PAGE_READWRITE, (void *)1, 1) == ACCESS);
    CHECK(map(section, proc, at, offset, len, 0, PAGE_READWRITE, NULL, 0) == 0);
    BYTE *first = (BYTE *)word(buf + 17);
    CHECK(first && !((uintptr_t)first & 0xffff) && word(buf + 25) == 0x11000);
    first[0x10001] = 0xab;
    write_word(buf + 17, 0);
    write_word(buf + 25, 2);
    write_word(buf + 33, 0x10000);
    CHECK(map(ro, proc, at, offset, len, 0, PAGE_READONLY, NULL, 0) == 0);
    BYTE *second = (BYTE *)word(buf + 17);
    CHECK(second && !((uintptr_t)second & 0xffff) && second[1] == 0xab && word(buf + 25) == 4096);
    CHECK(close_nt(ro) == 0 && close_nt(section) == 0);
    CHECK(unmap(proc, first, 8) == INVALID);
    CHECK(unmap(proc, first + 5, 1) == 0 && unmap(proc, first, 0) == NOT_VIEW);
    CHECK(second[1] == 0xab && unmap(proc, second, 0) == 0);
    CHECK(buf[0] == 0xac && buf[41] == 0xac);

    WCHAR self[1024];
    DWORD n = GetModuleFileNameW(NULL, self, 1024);
    CHECK(n && n < 1024);
    HANDLE file = CreateFileW(self, GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                              NULL, OPEN_EXISTING, 0, NULL);
    CHECK(file != INVALID_HANDLE_VALUE);
    CHECK(create(h, SECTION_MAP_READ, NULL, NULL, PAGE_READONLY, SEC_COMMIT, file, NULL, 0) == 0);
    CHECK(CloseHandle(file));
    write_word(buf + 17, 0);
    write_word(buf + 25, 2);
    section = (HANDLE)word(buf + 1);
    CHECK(map(section, proc, at, NULL, len, 0, PAGE_READONLY, NULL, 0) == 0);
    CHECK(close_nt(section) == 0);
    const BYTE *pe = (const BYTE *)word(buf + 17);
    CHECK(pe[0] == 'M' && pe[1] == 'Z');
    CHECK(unmap(proc, pe + 1, 0) == 0);
    puts("PASS ntdll_sections");
    return 0;
}
