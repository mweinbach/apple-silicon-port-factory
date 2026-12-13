// Resolve Win64 entry points and pass unaligned caller-owned NLS and context records.
#undef _WIN32_WINNT
#include "check.h"

#define NT(ret, name, ...)                                                 \
    ret(WINAPI *p##name)(__VA_ARGS__) = (void *)GetProcAddress(nt, #name); \
    CHECK(p##name != NULL)

static int nls(HMODULE nt) {
    NT(void, RtlInitCodePageTable, const WORD *, void *);
    NT(void, RtlInitNlsTables, const WORD *, const WORD *, const WORD *, void *);
    NT(LONG, RtlCustomCPToUnicodeN, const void *, WCHAR *, DWORD, DWORD *, const BYTE *, DWORD);
    NT(LONG, RtlUnicodeToCustomCPN, const void *, BYTE *, DWORD, DWORD *, const WCHAR *, DWORD);
    NT(LONG, RtlUpcaseUnicodeToCustomCPN, const void *, BYTE *, DWORD, DWORD *, const WCHAR *, DWORD);

    enum { MB = 14, RANGES = MB + 257, OFFSETS = RANGES + 1, WIDE_MAP = OFFSETS + 513 };
    static WORD file[WIDE_MAP + 65536];
    file[0] = 13;
    file[1] = 932;
    file[2] = 2;
    file[7] = 0x8181;
    file[13] = WIDE_MAP - MB;
    file[MB + 'a'] = 'a';
    file[RANGES] = 1;
    file[OFFSETS + 0x81] = 256;
    file[OFFSETS + 256 + 0x40] = 0x4e00;
    file[WIDE_MAP - 1] = 4;
    file[WIDE_MAP + 'a'] = 'a';
    file[WIDE_MAP + 'A'] = 'A';
    file[WIDE_MAP + 0x4e00] = 0x8140;
    BYTE raw[146];
    memset(raw, 0xcc, sizeof(raw));
    BYTE *cp = raw + 1;
    pRtlInitCodePageTable(file, cp);
    CHECK(raw[0] == 0xcc && raw[65] == 0xcc && cp[12] == 1);
    const BYTE input[] = {'a', 0x81, 0x40, 0x81};
    BYTE wide[8], result[4], count[6];
    memset(wide, 0xcc, sizeof(wide));
    memset(result, 0xcc, sizeof(result));
    memset(count, 0xcc, sizeof(count));
    WCHAR *out = (WCHAR *)(wide + 1);
    DWORD *written = (DWORD *)(count + 1);
    CHECK(!pRtlCustomCPToUnicodeN(cp, out, 5, written, input, sizeof(input)));
    CHECK(!memcmp(wide, "\xcc\x61\0\0\x4e\xcc\xcc\xcc", 8));
    CHECK(!memcmp(count, "\xcc\x04\0\0\0\xcc", 6));
    CHECK(!pRtlUnicodeToCustomCPN(cp, result, 2, written, out, 5));
    CHECK(count[1] == 1 && result[0] == 'a' && result[1] == 0xcc);
    CHECK(!pRtlUpcaseUnicodeToCustomCPN(cp, result, 3, NULL, out, 4));
    CHECK(!memcmp(result, "\x41\x81\x40\xcc", 4));

    WORD utf[] = {0, 65001}, cases[] = {1, 2, 7, 8, 9};
    WORD *upper, *lower;
    pRtlInitNlsTables(file, utf, cases, cp);
    memcpy(&upper, cp + 128, 8);
    memcpy(&lower, cp + 136, 8);
    CHECK(upper == cases + 2 && lower == cases + 4);
    CHECK(cp[2] == 4 && cp[64 + 2] == 2 && raw[145] == 0xcc);
    return 0;
}

static int contexts(HMODULE nt) {
    NT(LONG, RtlCopyContext, BYTE *, DWORD, BYTE *);
    NT(LONG, RtlCopyExtendedContext, BYTE *, DWORD, BYTE *);
    NT(ULONGLONG, RtlGetEnabledExtendedFeatures, ULONGLONG);
    NT(LONG, RtlGetExtendedContextLength, ULONG, ULONG *);
    NT(LONG, RtlGetExtendedContextLength2, ULONG, ULONG *, ULONGLONG);
    NT(ULONGLONG, RtlGetExtendedFeaturesMask, BYTE *);
    NT(LONG, RtlInitializeExtendedContext, void *, ULONG, BYTE **);
    NT(LONG, RtlInitializeExtendedContext2, void *, ULONG, BYTE **, ULONGLONG);
    NT(void *, RtlLocateExtendedFeature, BYTE *, ULONG, ULONG *);
    NT(void *, RtlLocateExtendedFeature2, BYTE *, ULONG, const void *, ULONG *);
    NT(void *, RtlLocateLegacyContext, BYTE *, ULONG *);
    NT(void, RtlSetExtendedFeaturesMask, BYTE *, ULONGLONG);

    const ULONG flags = 0x100042; // AMD64, XSTATE and integer registers.
    ULONG len = 0xabababab;
    SetLastError(0x7007);
    CHECK((ULONG)pRtlGetExtendedContextLength(0, &len) == 0xc000000d);
    CHECK(len == 0xabababab && GetLastError() == 0x7007);
    CHECK(pRtlGetEnabledExtendedFeatures(UINT64_MAX) == 7);
    CHECK(!pRtlGetExtendedContextLength(flags, &len) && len == 0x66f);
    CHECK(!pRtlGetExtendedContextLength2(flags, &len, 3) && len == 0x56f);
    BYTE first[0x700], second[0x700], *a, *b;
    memset(first, 0xaa, sizeof(first));
    memset(second, 0xbb, sizeof(second));
    CHECK(!pRtlInitializeExtendedContext(first + 1, flags, &a));
    CHECK(!pRtlInitializeExtendedContext2(second + 1, flags, &b, 7));
    BYTE *src = pRtlLocateLegacyContext(a, &len);
    BYTE *dst = pRtlLocateLegacyContext(b, NULL);
    CHECK(src && dst && len == 0x4d0 && a == src + len && b == dst + len);
    CHECK(!((uintptr_t)src & 15) && !((uintptr_t)dst & 15));
    BYTE *ymm = pRtlLocateExtendedFeature(a, 2, &len);
    CHECK(ymm && len == 256 && !((uintptr_t)ymm & 63));
    DWORD config[256] = {0};
    config[0] = 4;
    config[10] = 576;
    config[11] = 256;
    BYTE *target = pRtlLocateExtendedFeature2(b, 2, config, &len);
    CHECK(target && len == 256 && target == pRtlLocateExtendedFeature(b, 2, NULL));
    ymm[255] = 0xde;
    pRtlSetExtendedFeaturesMask(a, UINT64_MAX);
    CHECK(pRtlGetExtendedFeaturesMask(a) == 4);
    CHECK(!pRtlCopyContext(dst, 0x100002, src));
    CHECK(dst[0x78] == 0xaa && dst[0xf8] == 0xbb && target[255] == 0);
    CHECK(!pRtlCopyExtendedContext(b, flags, a));
    CHECK(target[255] == 0xde && pRtlGetExtendedFeaturesMask(b) == 4);
    return 0;
}

int main(void) {
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(nt && nls(nt) == 0 && contexts(nt) == 0);
    puts("PASS ntdll_nls_context");
    return 0;
}
