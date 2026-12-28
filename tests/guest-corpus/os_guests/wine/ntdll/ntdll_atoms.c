#undef _WIN32_WINNT
#include "check.h"

#define BIND(var, ret, symbol, ...)                                                                     \
    ret(WINAPI *var)(__VA_ARGS__) = (ret(WINAPI *)(__VA_ARGS__))(void *)GetProcAddress(ntdll, #symbol); \
    CHECK(var)
#define INVALID ((LONG)0xc000000d)
#define ACCESS ((LONG)0xc0000005)
#define BAD_CLASS ((LONG)0xc0000003)
#define BAD_HANDLE ((LONG)0xc0000008)
#define TOO_SMALL ((LONG)0xc0000023)
#define NOT_FOUND ((LONG)0xc0000034)

static WORD get16(const void *p) {
    WORD n;
    memcpy(&n, p, 2);
    return n;
}
static DWORD get32(const void *p) {
    DWORD n;
    memcpy(&n, p, 4);
    return n;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
    CHECK(ntdll);
    BIND(add, LONG, NtAddAtom, const WCHAR *, ULONG, WORD *);
    BIND(find, LONG, NtFindAtom, const WCHAR *, ULONG, WORD *);
    BIND(del, LONG, NtDeleteAtom, ULONG);
    BIND(query, LONG, NtQueryInformationAtom, ULONG, ULONG, BYTE *, ULONG, ULONG *);
    static const WCHAR name[] = L"CorpusRawAtom";
    static const WCHAR alt[] = L"CORPUSRAWATOM";
    const ULONG n = sizeof(name) - 2;
    BYTE src[sizeof(name) + 1], slot[4], out[80], len[6];
    memcpy(src + 1, name, sizeof(name));
    memset(slot, 0x55, sizeof(slot));
    memset(out, 0x55, sizeof(out));
    memset(len, 0x55, sizeof(len));
    ULONG *size = (ULONG *)(len + 1);
    WORD *value = (WORD *)(slot + 1);
    SetLastError(0x12345);
    CHECK(find(name, n, value) == NOT_FOUND && get16(value) == 0);
    CHECK(add((WCHAR *)(src + 1), n, value) == 0);
    WORD first = get16(value);
    CHECK(first >= 0xc000 && slot[0] == 0x55 && slot[3] == 0x55);
    CHECK(find(alt, n, value) == 0 && get16(value) == first);
    CHECK(GetLastError() == 0x12345);
    CHECK(GlobalAddAtomW(alt) == first);
    CHECK(query(first, 0, out + 1, 7, size) == INVALID && get32(size) == 0x55555555);
    CHECK(query(first, 1, out + 1, 8, size) == BAD_CLASS);
    CHECK(query(first, 0, out + 1, 8, size) == TOO_SMALL && get32(size) == n + 8);
    CHECK(get16(out + 1) == 2 && get16(out + 3) == 0 && get16(out + 5) == n && get16(out + 7) == 0x5555);
    for (ULONG i = 1; i <= n / 2; i++) {
        memset(out, 0x55, sizeof(out));
        CHECK(query(0xdead0000 | first, 0, out + 1, 8 + i * 2, size) == 0);
        CHECK(get16(out + 1) == 2 && get16(out + 3) == 0 && get16(out + 5) == 2 * i);
        CHECK(!memcmp(out + 7, name, 2 * i) && get16(out + 7 + 2 * i) == 0);
        CHECK(out[0] == 0x55 && out[9 + 2 * i] == 0x55 && get32(size) == 8 + 2 * i);
        CHECK(len[0] == 0x55 && len[5] == 0x55);
    }
    CHECK(GlobalDeleteAtom(first) == 0);
    CHECK(query(first, 0, out + 1, 32, size) == 0 && get16(out + 1) == 1);
    CHECK(del(0xbaad0000 | first) == 0);
    CHECK(del(first) == BAD_HANDLE);
    CHECK(find(alt, n, value) == NOT_FOUND && get16(value) == 0);
    CHECK(add(name, 512, value) == INVALID);
    CHECK(add(name, n, (WORD *)1) == ACCESS);
    CHECK(add((const WCHAR *)77, 0, value) == 0 && get16(value) == 77);
    CHECK(find(L"#77", 6, value) == 0 && get16(value) == 77);
    CHECK(query(77, 0, out + 1, 32, size) == 0);
    CHECK(get16(out + 1) == 1 && get16(out + 3) == 1 && get16(out + 5) == 6);
    CHECK(!memcmp(out + 7, L"#77", 8));
    CHECK(del(77) == 0 && del(0) == BAD_HANDLE);

    BYTE *pages = VirtualAlloc(NULL, 0x8000, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(pages);
    DWORD old = 0;
    CHECK(VirtualProtect(pages + 0x4000, 0x4000, PAGE_NOACCESS, &old));
    BYTE *end = pages + 0x4000 - n;
    memcpy(end, name, n);
    CHECK(add((const WCHAR *)end, n, value) == 0);
    first = get16(value);
    CHECK(find((const WCHAR *)end, n + 2, value) == ACCESS);
    CHECK(query(first, 0, end - 7, n + 8, size) == ACCESS);
    CHECK(query(first, 0, end - 8, n + 8, size) == 0);
    CHECK(!memcmp(end - 2, name, n + 2));
    CHECK(del(first) == 0 && VirtualFree(pages, 0, MEM_RELEASE));
    puts("PASS ntdll_atoms");
    return 0;
}
