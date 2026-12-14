// Dynamic Win64 guest test for retail x64 mfplat.dll guest-local sockaddr and
// adapter address exports:
//   MFCompareSockaddrAddresses, MFGetSockaddrFromNumericName,
//   MFGetNumericNameFromSockaddr, MFSetSockaddrAny,
//   MFGetAdaptersAddresses, MFFreeAdaptersAddresses.
#undef _WIN32_WINNT
#include "check.h"
#include <stdint.h>
#include <string.h>
#include <wchar.h>

typedef HRESULT (WINAPI *PfnMFStartup)(ULONG, DWORD);
typedef HRESULT (WINAPI *PfnMFShutdown)(void);
typedef HRESULT (WINAPI *PfnMFCompareSockaddrAddresses)(const void *, const void *);
typedef HRESULT (WINAPI *PfnMFSetSockaddrAny)(UINT32, void *);
typedef HRESULT (WINAPI *PfnMFGetSockaddrFromNumericName)(UINT32, LPCWSTR, void *);
typedef HRESULT (WINAPI *PfnMFGetNumericNameFromSockaddr)(
    const void *, LPWSTR, DWORD *, LPWSTR, DWORD *);
typedef HRESULT (WINAPI *PfnMFGetAdaptersAddresses)(ULONG, void **);
typedef HRESULT (WINAPI *PfnMFFreeAdaptersAddresses)(void *);

#define MF_VERSION_VAL                 0x00020070u
#define MFSTARTUP_FULL_VAL             0u

#define HR_OK                          ((HRESULT)0x00000000L)
#define HR_FALSE                       ((HRESULT)0x00000001L)
#define HR_INVALIDARG                  ((HRESULT)0x80070057L)
#define HR_INSUFFICIENT_BUFFER         ((HRESULT)0x8007007AL)
#define HR_NO_DATA                     ((HRESULT)0x800700E8L)
#define HR_WSAEAFNOSUPPORT             ((HRESULT)0x8007273FL)
#define HR_WSAHOST_NOT_FOUND           ((HRESULT)0x80072AF9L)
#define HR_MF_PLATFORM_NOT_INITIALIZED ((HRESULT)0xC00D36B0L)

#define LOCAL_AF_UNSPEC  0u
#define LOCAL_AF_INET    2u
#define LOCAL_AF_ATM     22u
#define LOCAL_AF_INET6   23u

static WORD get_u16(const BYTE *p) { WORD v = 0; memcpy(&v, p, 2); return v; }
static DWORD get_u32(const BYTE *p) { DWORD v = 0; memcpy(&v, p, 4); return v; }
static void *get_ptr(const BYTE *p) { void *v = NULL; memcpy(&v, p, sizeof(v)); return v; }
static void put_u16(BYTE *p, WORD v) { memcpy(p, &v, 2); }
static void put_u32(BYTE *p, DWORD v) { memcpy(p, &v, 4); }

static void fill_v4(BYTE *sa, BYTE a, BYTE b, BYTE c, BYTE d, WORD port_host) {
    memset(sa, 0, 16);
    put_u16(sa + 0, (WORD)LOCAL_AF_INET);
    sa[2] = (BYTE)(port_host >> 8);
    sa[3] = (BYTE)(port_host & 0xFFu);
    sa[4] = a;
    sa[5] = b;
    sa[6] = c;
    sa[7] = d;
}

static void fill_v6(BYTE *sa, const BYTE addr[16], WORD port_host, DWORD flow, DWORD scope) {
    memset(sa, 0, 28);
    put_u16(sa + 0, (WORD)LOCAL_AF_INET6);
    sa[2] = (BYTE)(port_host >> 8);
    sa[3] = (BYTE)(port_host & 0xFFu);
    put_u32(sa + 4, flow);
    memcpy(sa + 8, addr, 16);
    put_u32(sa + 24, scope);
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE mf = LoadLibraryW(L"mfplat.dll");
    CHECK(k32 != NULL && mf != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(mf));

    PfnMFStartup pMFStartup = (PfnMFStartup)(void *)GetProcAddress(mf, "MFStartup");
    PfnMFShutdown pMFShutdown = (PfnMFShutdown)(void *)GetProcAddress(mf, "MFShutdown");
    PfnMFCompareSockaddrAddresses pCompare =
        (PfnMFCompareSockaddrAddresses)(void *)GetProcAddress(mf, "MFCompareSockaddrAddresses");
    PfnMFSetSockaddrAny pSetAny =
        (PfnMFSetSockaddrAny)(void *)GetProcAddress(mf, "MFSetSockaddrAny");
    PfnMFGetSockaddrFromNumericName pFromName =
        (PfnMFGetSockaddrFromNumericName)(void *)GetProcAddress(mf, "MFGetSockaddrFromNumericName");
    PfnMFGetNumericNameFromSockaddr pToName =
        (PfnMFGetNumericNameFromSockaddr)(void *)GetProcAddress(mf, "MFGetNumericNameFromSockaddr");
    PfnMFGetAdaptersAddresses pGetAdapters =
        (PfnMFGetAdaptersAddresses)(void *)GetProcAddress(mf, "MFGetAdaptersAddresses");
    PfnMFFreeAdaptersAddresses pFreeAdapters =
        (PfnMFFreeAdaptersAddresses)(void *)GetProcAddress(mf, "MFFreeAdaptersAddresses");

    CHECK(pMFStartup && pMFShutdown && pCompare && pSetAny);
    CHECK(pFromName && pToName && pGetAdapters && pFreeAdapters);

    // 1. Before MFStartup: sockaddr helpers require initialized platform,
    //    while MFGetAdaptersAddresses / MFFreeAdaptersAddresses do not.
    {
        BYTE sa[28];
        WCHAR host[128];
        DWORD host_len = 128;
        memset(sa, 0, sizeof(sa));
        CHECK(pCompare(sa, sa) == HR_MF_PLATFORM_NOT_INITIALIZED);
        CHECK(pSetAny(LOCAL_AF_INET, sa) == HR_MF_PLATFORM_NOT_INITIALIZED);
        CHECK(pFromName(LOCAL_AF_INET, L"127.0.0.1", sa) == HR_MF_PLATFORM_NOT_INITIALIZED);
        CHECK(pToName(sa, host, &host_len, NULL, NULL) == HR_MF_PLATFORM_NOT_INITIALIZED);

        void *pre_list = NULL;
        CHECK(pGetAdapters(LOCAL_AF_UNSPEC, &pre_list) == HR_OK && pre_list != NULL);
        CHECK(pFreeAdapters(pre_list) == HR_OK);
        CHECK(pFreeAdapters(NULL) == HR_OK);
    }

    CHECK(pMFStartup(MF_VERSION_VAL, MFSTARTUP_FULL_VAL) == HR_OK);

    // 2. MFSetSockaddrAny: AF_INET (8 bytes written), AF_INET6 (28 bytes zeroed), errors.
    {
        BYTE v4[16];
        memset(v4, 0xCC, sizeof(v4));
        CHECK(pSetAny(LOCAL_AF_INET, v4) == HR_OK);
        CHECK(get_u16(v4) == LOCAL_AF_INET);
        for (int i = 2; i < 8; i++) CHECK(v4[i] == 0);
        for (int i = 8; i < 16; i++) CHECK(v4[i] == 0xCC);

        BYTE v6[28];
        memset(v6, 0xDD, sizeof(v6));
        CHECK(pSetAny(LOCAL_AF_INET6, v6) == HR_OK);
        CHECK(get_u16(v6) == LOCAL_AF_INET6);
        for (int i = 2; i < 28; i++) CHECK(v6[i] == 0);

        CHECK(pSetAny(LOCAL_AF_UNSPEC, v4) == HR_INVALIDARG);
        CHECK(pSetAny(LOCAL_AF_INET, NULL) == HR_INVALIDARG);
        CHECK(pSetAny(99u, v4) == HR_WSAEAFNOSUPPORT);
    }

    // 3. MFCompareSockaddrAddresses: ignores ports, flowinfo, and scope_id.
    {
        BYTE a4[16], b4[16], c4[16];
        fill_v4(a4, 192, 0, 2, 10, 80);
        fill_v4(b4, 192, 0, 2, 10, 443);
        fill_v4(c4, 192, 0, 2, 11, 80);
        CHECK(pCompare(a4, b4) == HR_OK);
        CHECK(pCompare(a4, c4) == HR_FALSE);

        const BYTE ip6_a[16] = {0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1};
        const BYTE ip6_b[16] = {0x20, 0x01, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2};
        BYTE a6[28], b6[28], c6[28];
        fill_v6(a6, ip6_a, 8080, 0x1111u, 3u);
        fill_v6(b6, ip6_a, 9090, 0x2222u, 7u);
        fill_v6(c6, ip6_b, 8080, 0x1111u, 3u);
        CHECK(pCompare(a6, b6) == HR_OK);
        CHECK(pCompare(a6, c6) == HR_FALSE);
        CHECK(pCompare(a4, a6) == HR_FALSE);
        CHECK(pCompare(NULL, a4) == HR_FALSE);
        CHECK(pCompare(a4, NULL) == HR_FALSE);

        BYTE unk1[16], unk2[16];
        memset(unk1, 0, sizeof(unk1));
        memset(unk2, 0, sizeof(unk2));
        put_u16(unk1, 99);
        put_u16(unk2, 99);
        CHECK(pCompare(unk1, unk2) == HR_FALSE);
    }

    // 4. MFGetSockaddrFromNumericName & MFGetNumericNameFromSockaddr round-trip + unaligned I/O.
    {
        BYTE raw[31];
        memset(raw, 0xEE, sizeof(raw));
        BYTE *unaligned_sa = raw + 1;

        CHECK(pFromName(LOCAL_AF_INET, L"192.0.2.42", unaligned_sa) == HR_OK);
        CHECK(get_u16(unaligned_sa) == LOCAL_AF_INET);
        CHECK(unaligned_sa[2] == 0 && unaligned_sa[3] == 0);
        CHECK(unaligned_sa[4] == 192 && unaligned_sa[5] == 0 &&
              unaligned_sa[6] == 2 && unaligned_sa[7] == 42);
        // Set port 8080 (0x1F90) in network byte order.
        unaligned_sa[2] = 0x1F;
        unaligned_sa[3] = 0x90;

        // Size query: NULL host + NULL port sets both minimums (128, 20).
        DWORD host_len = 0;
        DWORD port_len = 0;
        CHECK(pToName(unaligned_sa, NULL, &host_len, NULL, &port_len) == HR_OK);
        CHECK(host_len == 128u && port_len == 20u);

        // Size query with non-NULL port buffer only updates host_len.
        WCHAR port_buf[20];
        host_len = 0;
        port_len = 77u;
        CHECK(pToName(unaligned_sa, NULL, &host_len, port_buf, &port_len) == HR_OK);
        CHECK(host_len == 128u && port_len == 77u);

        // Insufficient buffer checks.
        WCHAR host_buf[128];
        host_len = 127u;
        port_len = 20u;
        CHECK(pToName(unaligned_sa, host_buf, &host_len, port_buf, &port_len) ==
              HR_INSUFFICIENT_BUFFER);
        CHECK(host_len == 128u);

        host_len = 128u;
        port_len = 19u;
        CHECK(pToName(unaligned_sa, host_buf, &host_len, port_buf, &port_len) ==
              HR_INSUFFICIENT_BUFFER);
        CHECK(port_len == 20u);

        // Format IPv4 + port.
        host_len = 128u;
        port_len = 20u;
        CHECK(pToName(unaligned_sa, host_buf, &host_len, port_buf, &port_len) == HR_OK);
        CHECK(wcscmp(host_buf, L"192.0.2.42") == 0 && host_len == 11u);
        CHECK(wcscmp(port_buf, L"8080") == 0 && port_len == 5u);

        // Format IPv4 without port.
        host_len = 128u;
        CHECK(pToName(unaligned_sa, host_buf, &host_len, NULL, NULL) == HR_OK);
        CHECK(wcscmp(host_buf, L"192.0.2.42") == 0 && host_len == 11u);

        // Bracketed IPv6 with numeric scope ID via AF_UNSPEC + round-trip.
        CHECK(pFromName(LOCAL_AF_UNSPEC, L"[fe80::1%5]", unaligned_sa) == HR_OK);
        CHECK(get_u16(unaligned_sa) == LOCAL_AF_INET6);
        CHECK(get_u32(unaligned_sa + 24) == 5u);
        unaligned_sa[2] = 0x01;
        unaligned_sa[3] = 0xBB; // 443

        host_len = 128u;
        port_len = 20u;
        CHECK(pToName(unaligned_sa, host_buf, &host_len, port_buf, &port_len) == HR_OK);
        CHECK(wcscmp(host_buf, L"fe80::1%5") == 0 && host_len == 10u);
        CHECK(wcscmp(port_buf, L"443") == 0 && port_len == 4u);

        BYTE reparsed[28];
        CHECK(pFromName(LOCAL_AF_INET6, host_buf, reparsed) == HR_OK);
        CHECK(pCompare(unaligned_sa, reparsed) == HR_OK);
        CHECK(get_u32(reparsed + 24) == 5u);

        // Negative validation cases (strictly local, no DNS).
        CHECK(pFromName(LOCAL_AF_UNSPEC, L"localhost", reparsed) == HR_WSAHOST_NOT_FOUND);
        CHECK(pFromName(LOCAL_AF_INET, L"::1", reparsed) == HR_WSAHOST_NOT_FOUND);
        CHECK(pFromName(LOCAL_AF_INET6, L"127.0.0.1", reparsed) == HR_WSAHOST_NOT_FOUND);
        CHECK(pFromName(LOCAL_AF_ATM, L"127.0.0.1", reparsed) == HR_INVALIDARG);
        CHECK(pFromName(LOCAL_AF_INET, NULL, reparsed) == HR_INVALIDARG);
        CHECK(pFromName(LOCAL_AF_INET, L"127.0.0.1", NULL) == HR_INVALIDARG);
        CHECK(pFromName(99u, L"127.0.0.1", reparsed) == HR_WSAEAFNOSUPPORT);

        CHECK(pToName(NULL, host_buf, &host_len, NULL, NULL) == HR_INVALIDARG);
        CHECK(pToName(unaligned_sa, host_buf, NULL, NULL, NULL) == HR_INVALIDARG);
        CHECK(pToName(unaligned_sa, host_buf, &host_len, port_buf, NULL) == HR_INVALIDARG);

        BYTE atm_sa[16];
        memset(atm_sa, 0, sizeof(atm_sa));
        put_u16(atm_sa, (WORD)LOCAL_AF_ATM);
        host_len = 128u;
        CHECK(pToName(atm_sa, host_buf, &host_len, NULL, NULL) == HR_INVALIDARG);

        BYTE bad_sa[16];
        memset(bad_sa, 0, sizeof(bad_sa));
        put_u16(bad_sa, 99u);
        host_buf[0] = L'X';
        port_buf[0] = L'Y';
        host_len = 128u;
        port_len = 20u;
        CHECK(pToName(bad_sa, host_buf, &host_len, port_buf, &port_len) == HR_WSAEAFNOSUPPORT);
        CHECK(host_buf[0] == 0 && port_buf[0] == 0);
    }

    // 5. MFGetAdaptersAddresses & MFFreeAdaptersAddresses.
    {
        CHECK(pGetAdapters(LOCAL_AF_UNSPEC, NULL) == HR_INVALIDARG);

        void *bad_list = (void *)(uintptr_t)0x1234u;
        CHECK(pGetAdapters(999u, &bad_list) == HR_INVALIDARG);
        CHECK(bad_list == NULL);

        void *list = NULL;
        CHECK(pGetAdapters(LOCAL_AF_INET, &list) == HR_OK && list != NULL);

        int adapters_seen = 0;
        int unicast_seen = 0;
        const BYTE *node = (const BYTE *)list;
        while (node != NULL && adapters_seen < 256) {
            adapters_seen++;
            CHECK(get_u32(node + 0x00) >= 0x100u);
            CHECK(get_ptr(node + 0x10) != NULL); // AdapterName
            CHECK(get_ptr(node + 0x48) != NULL); // FriendlyName
            // Flags 0x0E skip anycast (+0x20), multicast (+0x28), and DNS (+0x30).
            CHECK(get_ptr(node + 0x20) == NULL);
            CHECK(get_ptr(node + 0x28) == NULL);
            CHECK(get_ptr(node + 0x30) == NULL);

            const BYTE *uc = (const BYTE *)get_ptr(node + 0x18);
            while (uc != NULL && unicast_seen < 1024) {
                const BYTE *sa = (const BYTE *)get_ptr(uc + 0x10);
                DWORD salen = get_u32(uc + 0x18);
                CHECK(sa != NULL && salen == 16u && get_u16(sa) == LOCAL_AF_INET);
                WCHAR ip_txt[128];
                DWORD ip_len = 128u;
                CHECK(pToName(sa, ip_txt, &ip_len, NULL, NULL) == HR_OK && ip_len > 1u);
                BYTE parsed[16];
                CHECK(pFromName(LOCAL_AF_INET, ip_txt, parsed) == HR_OK);
                CHECK(pCompare(sa, parsed) == HR_OK);
                unicast_seen++;
                uc = (const BYTE *)get_ptr(uc + 0x08);
            }
            node = (const BYTE *)get_ptr(node + 0x08);
        }
        CHECK(adapters_seen >= 1 && unicast_seen >= 1);
        CHECK(pFreeAdapters(list) == HR_OK);

        void *v6_list = NULL;
        HRESULT hr6 = pGetAdapters(LOCAL_AF_INET6, &v6_list);
        if (hr6 == HR_OK) {
            CHECK(v6_list != NULL);
            const BYTE *n6 = (const BYTE *)v6_list;
            const BYTE *uc6 = (const BYTE *)get_ptr(n6 + 0x18);
            if (uc6 != NULL) {
                const BYTE *sa6 = (const BYTE *)get_ptr(uc6 + 0x10);
                CHECK(sa6 != NULL && get_u16(sa6) == LOCAL_AF_INET6);
                CHECK(pCompare(sa6, sa6) == HR_OK);
            }
            CHECK(pFreeAdapters(v6_list) == HR_OK);
        } else {
            CHECK(hr6 == HR_NO_DATA && v6_list == NULL);
        }
    }

    CHECK(pMFShutdown() == HR_OK);

    // 6. After final MFShutdown: sockaddr helpers return MF_E_PLATFORM_NOT_INITIALIZED again.
    {
        BYTE sa[16];
        fill_v4(sa, 127, 0, 0, 1, 0);
        CHECK(pCompare(sa, sa) == HR_MF_PLATFORM_NOT_INITIALIZED);
    }

    puts("PASS zero_addrmf54");
    return 0;
}
