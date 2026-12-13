// Self-contained tests of the byte-counted NT APIs. No console session required.
#undef _WIN32_WINNT
#include "check.h"

typedef struct {
    USHORT len, max;
    WCHAR *buf;
} str16;
typedef struct {
    USHORT len, max;
    BYTE *buf;
} str8;
_Static_assert(sizeof(str16) == 16 && sizeof(str8) == 16, "Win64 string descriptors");
#define NT(ret, name, ...)                                                 \
    ret(WINAPI *p##name)(__VA_ARGS__) = (void *)GetProcAddress(nt, #name); \
    CHECK(p##name != NULL)

int main(void) {
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(nt);
    NT(LONG, RtlConsoleMultiByteToUnicodeN, WCHAR *, ULONG, ULONG *, const BYTE *, ULONG, ULONG *);
    NT(LONG, RtlUnicodeStringToCountedOemString, str8 *, const str16 *, BOOLEAN);
    NT(void, RtlFreeOemString, str8 *);
    CHECK(GetOEMCP() == 65001 && GetACP() == 65001);
    const BYTE text[] = {0xc3, 0xa9, 0, 0x7a};
    BYTE wide[10], count[6], flag[6];
    memset(wide, 0xcc, sizeof(wide));
    memset(count, 0xcc, sizeof(count));
    memset(flag, 0xcc, sizeof(flag));
    WCHAR *out = (WCHAR *)(wide + 1);
    ULONG *used = (ULONG *)(count + 1), *special = (ULONG *)(flag + 1);
    SetLastError(0x130d);
    CHECK(!pRtlConsoleMultiByteToUnicodeN(out, 3, used, text, 4, special));
    CHECK(GetLastError() == 0x130d);
    CHECK(!memcmp(wide, "\xcc\xe9\0\xcc", 4));
    CHECK(!memcmp(count, "\xcc\x02\0\0\0\xcc", 6));
    CHECK(!memcmp(flag, "\xcc\0\0\0\0\xcc", 6));
    CHECK(!pRtlConsoleMultiByteToUnicodeN(out, 8, NULL, text, 4, special));
    CHECK(!memcmp(wide, "\xcc\xe9\0\0\0z\0\xcc\xcc\xcc", 10));
    CHECK(!memcmp(flag, "\xcc\x01\0\0\0\xcc", 6));
    CHECK((ULONG)pRtlConsoleMultiByteToUnicodeN(out, 8, used, text, 4, NULL) == 0xc000000d);
    CHECK(count[1] == 2);

    str16 src = {6, 6, out};
    BYTE buffer[7], rawsrc[18], rawdst[18];
    memset(buffer, 0xcc, sizeof(buffer));
    memset(rawsrc, 0xcc, sizeof(rawsrc));
    memset(rawdst, 0xcc, sizeof(rawdst));
    str8 dst = {0, sizeof(text), buffer + 1};
    memcpy(rawsrc + 1, &src, sizeof(src));
    memcpy(rawdst + 1, &dst, sizeof(dst));
    CHECK(!pRtlUnicodeStringToCountedOemString((str8 *)(rawdst + 1), (str16 *)(rawsrc + 1), FALSE));
    memcpy(&dst, rawdst + 1, sizeof(dst));
    CHECK(dst.len == 4 && dst.max == 4 && dst.buf == buffer + 1);
    CHECK(!memcmp(dst.buf, text, 4) && buffer[0] == 0xcc && buffer[5] == 0xcc);
    CHECK(rawsrc[0] == 0xcc && rawsrc[17] == 0xcc && rawdst[0] == 0xcc && rawdst[17] == 0xcc);
    memset(buffer, 0x88, sizeof(buffer));
    dst.len = 1;
    dst.max = 3;
    CHECK((ULONG)pRtlUnicodeStringToCountedOemString(&dst, &src, FALSE) == 0x80000005);
    CHECK(dst.len == 1 && dst.max == 3 && buffer[1] == 0x88);
    WCHAR bad[] = {0x61, 0xd800};
    str16 invalid = {4, 4, bad};
    CHECK((ULONG)pRtlUnicodeStringToCountedOemString(&dst, &invalid, TRUE) == 0xc0000162);
    CHECK(dst.buf == buffer + 1 && dst.len == 1 && dst.max == 3);
    CHECK(!pRtlUnicodeStringToCountedOemString(&dst, &src, TRUE));
    CHECK(dst.len == 4 && dst.max == 4 && dst.buf && dst.buf != buffer + 1);
    CHECK(HeapSize(GetProcessHeap(), 0, dst.buf) == 4);
    CHECK(!memcmp(dst.buf, text, 4));
    pRtlFreeOemString(&dst);
    CHECK(!dst.buf);
    puts("PASS ntdll_counted_cp");
    return 0;
}
