// Wine 12.0-rc2 dlls/ntdll/tests/rtl.c vectors.
// Copyright 2003 Thomas Mertes, 2025 Zhiyi Zhang for CodeWeavers.
// SPDX-License-Identifier: LGPL-2.1-or-later
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

typedef struct {
    USHORT len, max;
    WCHAR *buf;
} counted;
typedef LONG(WINAPI *service_fn)(const counted *, PSID, ULONG *);
typedef LONG(WINAPI *cap_fn)(const counted *, PSID, PSID);
_Static_assert(sizeof(counted) == 16 && offsetof(counted, buf) == 8, "Win64 descriptor");

int main(void) {
    HMODULE nt = GetModuleHandleW(L"ntdll.dll");
    CHECK(nt != NULL);
    service_fn service = (void *)GetProcAddress(nt, "RtlCreateServiceSid");
    cap_fn cap = (void *)GetProcAddress(nt, "RtlDeriveCapabilitySidsFromName");
    CHECK(service && cap);
    WCHAR user_text[] = L"tESTsERVICE!";
    counted text = {22, 24, user_text};
    BYTE record[17], chars[25], bytes[50], group[46];
    memcpy(chars + 1, text.buf, 24);
    text.buf = (WCHAR *)(void *)(chars + 1);
    memcpy(record + 1, &text, 16);
    const counted *name = (void *)(record + 1);
    ULONG length = 0;
    CHECK(service(name, NULL, &length) == (LONG)0xc0000023 && length == 32);
    memset(bytes, 0xcd, sizeof(bytes));
    length = 31;
    CHECK(service(name, bytes + 1, &length) == (LONG)0xc0000023 && length == 32);
    for (int i = 0; i < 50; ++i)
        CHECK(bytes[i] == 0xcd);
    const ULONG expected[] = {0x601,     0x05000000,  80,         3892056402u,
                              659729507, 4115993473u, 1921682939, 1565901394};
    SetLastError(0x12345678);
    CHECK(!service(name, bytes + 1, &length));
    CHECK(GetLastError() == 0x12345678);
    CHECK(!memcmp(expected, bytes + 1, 32) && bytes[0] == 0xcd && bytes[33] == 0xcd);
    CHECK(!memcmp(chars + 1, user_text, 24) && !memcmp(record + 1, &text, 16));
    const ULONG hash[] = {0xddd798eb, 0x367bd9d0, 0x1c9e610a, 0x0c43dc7e,
                          0xe91d8625, 0x395e7cf8, 0xe6e7c3d2, 0x2661e620};
    const ULONG cprefix[] = {0xa01, 0x0f000000, 3, 1024};
    const ULONG gprefix[] = {0x901, 0x05000000, 32};
    text = (counted){8, 8, L"__aB"};
    memset(bytes, 0x12, sizeof(bytes));
    memset(group, 0x34, sizeof(group));
    CHECK(!cap(&text, group + 1, bytes + 1));
    CHECK(!memcmp(bytes + 1, cprefix, 16) && !memcmp(bytes + 17, hash, 32));
    CHECK(!memcmp(group + 1, gprefix, 12) && !memcmp(group + 13, hash, 32));
    CHECK(bytes[0] == 0x12 && bytes[49] == 0x12 && group[0] == 0x34 && group[45] == 0x34);
    WCHAR *legacy[] = {L"internetClient",
                       L"internetClientServer",
                       L"privateNetworkClientServer",
                       L"picturesLibrary",
                       L"videosLibrary",
                       L"musicLibrary",
                       L"documentsLibrary",
                       L"enterpriseAuthentication",
                       L"sharedUserCertificates",
                       L"removableStorage",
                       L"appointments",
                       L"contacts"};
    for (ULONG i = 0; i < 12; ++i) {
        USHORT n = (USHORT)(wcslen(legacy[i]) * 2);
        text = (counted){n, n, legacy[i]};
        ULONG short_sid[12] = {0x201, 0x0f000000, 3, i + 1};
        memset(bytes, 0x12, sizeof(bytes));
        CHECK(!cap(&text, group + 1, bytes + 1));
        CHECK(!memcmp(bytes + 1, short_sid, 48) && !memcmp(group + 1, gprefix, 12));
        CHECK(bytes[0] == 0x12 && bytes[49] == 0x12 && group[0] == 0x34 && group[45] == 0x34);
    }
    // A private 64 KiB read/write extent followed by a reserved extent.
    BYTE *base = VirtualAlloc(NULL, 131072, MEM_RESERVE, PAGE_NOACCESS);
    CHECK(base && VirtualAlloc(base, 65536, MEM_COMMIT, PAGE_READWRITE) == base);
    BYTE *end = base + 65536;
    memset(end - 48, 0x77, 48);
    memset(group, 0xab, sizeof(group));
    memset(bytes, 0xcd, sizeof(bytes));
    CHECK(service(&text, end - 31, &length) == (LONG)0xc0000005);
    CHECK(cap(&text, end - 43, bytes + 1) == (LONG)0xc0000005);
    CHECK(cap(&text, group + 1, end - 47) == (LONG)0xc0000005);
    for (int i = 1; i <= 48; ++i)
        CHECK(end[-i] == 0x77);
    for (int i = 0; i < 46; ++i)
        CHECK(group[i] == 0xab);
    for (int i = 0; i < 50; ++i)
        CHECK(bytes[i] == 0xcd);
    CHECK(!service(&text, end - 32, &length) && length == 32);
    CHECK(!cap(&text, end - 44, bytes + 1) && !memcmp(end - 44, gprefix, 12));
    CHECK(!cap(&text, group + 1, end - 48) && !memcmp(end - 48, bytes + 1, 48));
    CHECK(VirtualFree(base, 0, MEM_RELEASE));
    puts("PASS ntdll_sid_names");
    return 0;
}
