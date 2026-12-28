// Dynamic Win64 guest test for Windows 2000 dnsapi.dll exports:
// DnsWinsRecordFlagForString, DnsWinsRecordFlagString,
// DnsRelationalCompare_UTF8, DnsRelationalCompare_W,
// DnsCheckNameCollision_A, DnsCheckNameCollision_UTF8, DnsCheckNameCollision_W.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>

typedef LONG (WINAPI *DnsRelationalCompareUtf8Fn)(LPCSTR, LPCSTR, DWORD, DWORD *);
typedef LONG (WINAPI *DnsRelationalCompareWFn)(LPCWSTR, LPCWSTR, DWORD, DWORD *);
typedef DWORD (WINAPI *DnsWinsRecordFlagForStringFn)(LPCSTR, DWORD);
typedef char *(WINAPI *DnsWinsRecordFlagStringFn)(DWORD, char *);
typedef LONG (WINAPI *DnsCheckNameCollisionAFn)(LPCSTR, DWORD);
typedef LONG (WINAPI *DnsCheckNameCollisionUtf8Fn)(LPCSTR, DWORD);
typedef LONG (WINAPI *DnsCheckNameCollisionWFn)(LPCWSTR, DWORD);

typedef LONG (WINAPI *DnsReplaceRecordSetAFn)(void *, DWORD, HANDLE, void *, void *);
typedef LONG (WINAPI *DnsModifyRecordsInSetAFn)(void *, void *, DWORD, HANDLE, void *, void *);
typedef LONG (WINAPI *DnsRemoveRegistrationsFn)(void);
typedef DWORD (WINAPI *DnsGetIpAddressInfoListFn)(void **);
typedef void (WINAPI *DnsFreeFn)(void *, DWORD);

#define WINS_FLAG_SCOPE_VAL        0x80000000u
#define WINS_FLAG_LOCAL_VAL        0x00010000u
#define WINS_FLAG_INVALID_VAL      0xFFFFFFFFu

#define CMP_NOT_EQUAL_VAL          0u
#define CMP_EQUAL_VAL              1u
#define CMP_LEFT_PARENT_VAL        2u
#define CMP_RIGHT_PARENT_VAL       3u
#define CMP_INVALID_VAL            4u

#define DNS_TYPE_A_VAL             0x0001u
#define DNS_TYPE_CNAME_VAL         0x0005u
#define DNS_FREE_FLAT_VAL          0u
#define DNS_ERR_YXRRSET_VAL        9007L
#define DNS_ERR_INVALID_CHAR_VAL   9560L

typedef struct {
    void       *pNext;
    const char *pName;
    WORD        wType;
    WORD        wDataLength;
    DWORD       Flags;
    DWORD       dwTtl;
    DWORD       dwReserved;
    DWORD       IpAddress;
    DWORD       _pad;
} local_dns_a_rec_64;

typedef struct {
    void       *pNext;
    const char *pName;
    WORD        wType;
    WORD        wDataLength;
    DWORD       Flags;
    DWORD       dwTtl;
    DWORD       dwReserved;
    const char *pNameHost;
} local_dns_cname_rec_64;

_Static_assert(offsetof(local_dns_a_rec_64, IpAddress) == 32, "A record RDATA offset");
_Static_assert(offsetof(local_dns_cname_rec_64, pNameHost) == 32, "CNAME record RDATA offset");

#define GET_DNS(type, var, sym)                                  \
    type var = (type)(void *)GetProcAddress(dns, #sym);          \
    CHECK(var != NULL)

static DWORD make_ip4_nbo(BYTE a, BYTE b, BYTE c, BYTE d) {
    BYTE raw[4] = { a, b, c, d };
    DWORD out = 0;
    memcpy(&out, raw, 4);
    return out;
}

static uint32_t rd_u32_unaligned(const void *ptr) {
    uint32_t v = 0;
    memcpy(&v, ptr, sizeof(v));
    return v;
}

static void wr_u32_unaligned(void *ptr, uint32_t v) {
    memcpy(ptr, &v, sizeof(v));
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE dns = LoadLibraryW(L"dnsapi.dll");
    CHECK(k32 != NULL && dns != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(dns));

    GET_DNS(DnsWinsRecordFlagForStringFn, pWinsFlagForStr, DnsWinsRecordFlagForString);
    GET_DNS(DnsWinsRecordFlagStringFn, pWinsFlagStr, DnsWinsRecordFlagString);
    GET_DNS(DnsRelationalCompareUtf8Fn, pRelCmpUtf8, DnsRelationalCompare_UTF8);
    GET_DNS(DnsRelationalCompareWFn, pRelCmpW, DnsRelationalCompare_W);
    GET_DNS(DnsCheckNameCollisionAFn, pCheckCollA, DnsCheckNameCollision_A);
    GET_DNS(DnsCheckNameCollisionUtf8Fn, pCheckCollUtf8, DnsCheckNameCollision_UTF8);
    GET_DNS(DnsCheckNameCollisionWFn, pCheckCollW, DnsCheckNameCollision_W);

    GET_DNS(DnsReplaceRecordSetAFn, pReplaceA, DnsReplaceRecordSet_A);
    GET_DNS(DnsModifyRecordsInSetAFn, pModifyA, DnsModifyRecordsInSet_A);
    GET_DNS(DnsRemoveRegistrationsFn, pRemoveRegs, DnsRemoveRegistrations);
    GET_DNS(DnsGetIpAddressInfoListFn, pGetIpAddrInfo, DnsGetIpAddressInfoList);
    GET_DNS(DnsFreeFn, pDnsFree, DnsFree);

    const DWORD sentinel = 0x13579BDFUL;

    /* 1. DnsWinsRecordFlagForString & DnsWinsRecordFlagString */
    {
        SetLastError(sentinel);

        CHECK(pWinsFlagForStr("SCOPE", 0u) == WINS_FLAG_SCOPE_VAL);
        CHECK(pWinsFlagForStr("scope", 0u) == WINS_FLAG_SCOPE_VAL);
        CHECK(pWinsFlagForStr("ScOpE", 0u) == WINS_FLAG_SCOPE_VAL);
        CHECK(pWinsFlagForStr("LOCAL", 0u) == WINS_FLAG_LOCAL_VAL);
        CHECK(pWinsFlagForStr("local", 0u) == WINS_FLAG_LOCAL_VAL);
        CHECK(pWinsFlagForStr("LoCaL", 0u) == WINS_FLAG_LOCAL_VAL);

        /* Explicit length matches prefix only; odd-aligned input supported. */
        CHECK(pWinsFlagForStr("SCOPE_EXTRA", 5u) == WINS_FLAG_SCOPE_VAL);
        CHECK(pWinsFlagForStr("LOCAL999", 5u) == WINS_FLAG_LOCAL_VAL);
        static const char odd_in[8] = "\xAA" "local" "\xBB";
        CHECK(pWinsFlagForStr(odd_in + 1, 5u) == WINS_FLAG_LOCAL_VAL);

        /* Negative checks. */
        CHECK(pWinsFlagForStr("SCOPE", 4u) == WINS_FLAG_INVALID_VAL);
        CHECK(pWinsFlagForStr("SCOPE", 6u) == WINS_FLAG_INVALID_VAL);
        CHECK(pWinsFlagForStr("UNKNOWN", 0u) == WINS_FLAG_INVALID_VAL);
        CHECK(pWinsFlagForStr("", 0u) == WINS_FLAG_INVALID_VAL);
        CHECK(pWinsFlagForStr(NULL, 0u) == WINS_FLAG_INVALID_VAL);
        CHECK(pWinsFlagForStr((LPCSTR)(uintptr_t)0x1000u, 0u) == WINS_FLAG_INVALID_VAL);
        CHECK(pWinsFlagForStr((LPCSTR)(uintptr_t)0x1000u, 5u) == WINS_FLAG_INVALID_VAL);
        CHECK(GetLastError() == sentinel);

        /* DnsWinsRecordFlagString positive paths into odd-aligned buffer. */
        BYTE out_raw[32];
        memset(out_raw, 0xCC, sizeof(out_raw));
        char *dst = (char *)(out_raw + 1);

        char *end = pWinsFlagStr(0u, dst);
        CHECK(end == dst && strcmp(dst, "") == 0);

        end = pWinsFlagStr(WINS_FLAG_SCOPE_VAL, dst);
        CHECK(end == dst + 6 && strcmp(dst, "SCOPE ") == 0);

        end = pWinsFlagStr(WINS_FLAG_LOCAL_VAL, dst);
        CHECK(end == dst + 6 && strcmp(dst, "LOCAL ") == 0);

        end = pWinsFlagStr(WINS_FLAG_SCOPE_VAL | WINS_FLAG_LOCAL_VAL | 0x000000FFu, dst);
        CHECK(end == dst + 12 && strcmp(dst, "SCOPE LOCAL ") == 0);
        CHECK(out_raw[0] == 0xCCu && out_raw[31] == 0xCCu);
        CHECK(GetLastError() == sentinel);

        /* Negative output buffer guards. */
        SetLastError(0);
        CHECK(pWinsFlagStr(WINS_FLAG_SCOPE_VAL, NULL) == NULL);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        SetLastError(0);
        CHECK(pWinsFlagStr(WINS_FLAG_LOCAL_VAL, (char *)(uintptr_t)0x1000u) == NULL);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    }

    /* 2. DnsRelationalCompare_UTF8 & DnsRelationalCompare_W */
    {
        BYTE status_raw[8];
        memset(status_raw, 0xEE, sizeof(status_raw));
        DWORD *unaligned_status = (DWORD *)(void *)(status_raw + 1);

        SetLastError(sentinel);

        /* UTF-8 positive paths. */
        CHECK(pRelCmpUtf8("Example.COM.", "example.com", 0u, unaligned_status) == ERROR_SUCCESS);
        CHECK(rd_u32_unaligned(unaligned_status) == CMP_EQUAL_VAL);

        CHECK(pRelCmpUtf8("example.com", "sub.example.com.", 0u, unaligned_status) == ERROR_SUCCESS);
        CHECK(rd_u32_unaligned(unaligned_status) == CMP_LEFT_PARENT_VAL);

        CHECK(pRelCmpUtf8("a.b.example.com", "EXAMPLE.COM", 0u, unaligned_status) == ERROR_SUCCESS);
        CHECK(rd_u32_unaligned(unaligned_status) == CMP_RIGHT_PARENT_VAL);

        CHECK(pRelCmpUtf8(".", ".", 0u, unaligned_status) == ERROR_SUCCESS);
        CHECK(rd_u32_unaligned(unaligned_status) == CMP_EQUAL_VAL);

        CHECK(pRelCmpUtf8(".", "example.com", 0u, unaligned_status) == ERROR_SUCCESS);
        CHECK(rd_u32_unaligned(unaligned_status) == CMP_LEFT_PARENT_VAL);

        CHECK(pRelCmpUtf8("example.com", ".", 0u, unaligned_status) == ERROR_SUCCESS);
        CHECK(rd_u32_unaligned(unaligned_status) == CMP_RIGHT_PARENT_VAL);

        CHECK(pRelCmpUtf8("other.com", "example.com", 0u, unaligned_status) == ERROR_SUCCESS);
        CHECK(rd_u32_unaligned(unaligned_status) == CMP_NOT_EQUAL_VAL);

        CHECK(pRelCmpUtf8("myexample.com", "example.com", 0u, unaligned_status) == ERROR_SUCCESS);
        CHECK(rd_u32_unaligned(unaligned_status) == CMP_NOT_EQUAL_VAL);

        /* Non-RFC underscore label accepted. */
        CHECK(pRelCmpUtf8("_tcp.example.com", "example.com", 0u, unaligned_status) == ERROR_SUCCESS);
        CHECK(rd_u32_unaligned(unaligned_status) == CMP_RIGHT_PARENT_VAL);

        /* UTF-8 negative paths: ERROR_INVALID_DATA (13). */
        wr_u32_unaligned(unaligned_status, 0x77u);
        CHECK(pRelCmpUtf8(NULL, "example.com", 0u, unaligned_status) == ERROR_INVALID_DATA);
        CHECK(rd_u32_unaligned(unaligned_status) == 0x77u);
        CHECK(pRelCmpUtf8("example.com", NULL, 0u, unaligned_status) == ERROR_INVALID_DATA);
        CHECK(rd_u32_unaligned(unaligned_status) == 0x77u);
        CHECK(pRelCmpUtf8("example.com", "example.com", 0u, NULL) == ERROR_INVALID_DATA);
        CHECK(pRelCmpUtf8("example.com", "example.com", 0u, (DWORD *)(uintptr_t)0x1000u)
            == ERROR_INVALID_DATA);

        CHECK(pRelCmpUtf8("bad..name", "example.com", 0u, unaligned_status) == ERROR_INVALID_DATA);
        CHECK(rd_u32_unaligned(unaligned_status) == CMP_INVALID_VAL);
        CHECK(pRelCmpUtf8("bad name", "example.com", 0u, unaligned_status) == ERROR_INVALID_DATA);
        CHECK(rd_u32_unaligned(unaligned_status) == CMP_INVALID_VAL);
        CHECK(pRelCmpUtf8("", "example.com", 0u, unaligned_status) == ERROR_INVALID_DATA);
        CHECK(rd_u32_unaligned(unaligned_status) == CMP_INVALID_VAL);
        static const char bad_utf8[3] = { (char)0xFF, (char)0xFE, '\0' };
        CHECK(pRelCmpUtf8(bad_utf8, "example.com", 0u, unaligned_status) == ERROR_INVALID_DATA);
        CHECK(rd_u32_unaligned(unaligned_status) == CMP_INVALID_VAL);
        CHECK(pRelCmpUtf8((LPCSTR)(uintptr_t)0x1000u, "example.com", 0u, unaligned_status)
            == ERROR_INVALID_DATA);
        CHECK(rd_u32_unaligned(unaligned_status) == CMP_INVALID_VAL);

        /* Wide positive paths (including odd-aligned wide string & NULL out-status). */
        static const WCHAR w_parent[] = L"example.com";
        static const WCHAR w_child[] = L"SUB.EXAMPLE.COM.";
        BYTE odd_wbuf[sizeof(w_child) + 2];
        memset(odd_wbuf, 0x55, sizeof(odd_wbuf));
        memcpy(odd_wbuf + 1, w_child, sizeof(w_child));
        LPCWSTR odd_w_child = (LPCWSTR)(const void *)(odd_wbuf + 1);

        CHECK(pRelCmpW(w_parent, odd_w_child, 0u, unaligned_status) == ERROR_SUCCESS);
        CHECK(rd_u32_unaligned(unaligned_status) == CMP_LEFT_PARENT_VAL);

        CHECK(pRelCmpW(odd_w_child, w_parent, 0u, unaligned_status) == ERROR_SUCCESS);
        CHECK(rd_u32_unaligned(unaligned_status) == CMP_RIGHT_PARENT_VAL);

        CHECK(pRelCmpW(L"EXAMPLE.COM.", w_parent, 0u, NULL) == ERROR_SUCCESS);

        CHECK(pRelCmpW(L"myexample.com", w_parent, 0u, unaligned_status) == ERROR_SUCCESS);
        CHECK(rd_u32_unaligned(unaligned_status) == CMP_NOT_EQUAL_VAL);

        /* Wide negative paths: ERROR_INVALID_NAME (123) and writes CMP_INVALID_VAL. */
        CHECK(pRelCmpW(NULL, w_parent, 0u, unaligned_status) == ERROR_INVALID_NAME);
        CHECK(rd_u32_unaligned(unaligned_status) == CMP_INVALID_VAL);

        CHECK(pRelCmpW(L"bad..name", w_parent, 0u, unaligned_status) == ERROR_INVALID_NAME);
        CHECK(rd_u32_unaligned(unaligned_status) == CMP_INVALID_VAL);

        CHECK(pRelCmpW(L"bad name", w_parent, 0u, unaligned_status) == ERROR_INVALID_NAME);
        CHECK(rd_u32_unaligned(unaligned_status) == CMP_INVALID_VAL);

        CHECK(pRelCmpW((LPCWSTR)(uintptr_t)0x1000u, w_parent, 0u, unaligned_status)
            == ERROR_INVALID_NAME);
        CHECK(rd_u32_unaligned(unaligned_status) == CMP_INVALID_VAL);

        CHECK(pRelCmpW(L"bad..name", w_parent, 0u, NULL) == ERROR_INVALID_NAME);

        CHECK(pRelCmpW(w_parent, w_child, 0u, (DWORD *)(uintptr_t)0x1000u)
            == ERROR_INVALID_PARAMETER);

        CHECK(status_raw[0] == 0xEEu && status_raw[5] == 0xEEu);
        CHECK(odd_wbuf[0] == 0x55u && odd_wbuf[sizeof(odd_wbuf) - 1] == 0x55u);
        CHECK(GetLastError() == sentinel);
    }

    /* 3. DnsCheckNameCollision_{A,UTF8,W}: strictly local, zero wire networking */
    {
        CHECK(pRemoveRegs() == ERROR_SUCCESS);
        SetLastError(sentinel);

        /* Negative parameter and syntax validation checks. */
        CHECK(pCheckCollA(NULL, 0u) == ERROR_INVALID_PARAMETER);
        CHECK(pCheckCollUtf8(NULL, 0u) == ERROR_INVALID_PARAMETER);
        CHECK(pCheckCollW(NULL, 0u) == ERROR_INVALID_PARAMETER);
        CHECK(pCheckCollA((LPCSTR)(uintptr_t)0x1000u, 0u) == ERROR_INVALID_PARAMETER);
        CHECK(pCheckCollUtf8((LPCSTR)(uintptr_t)0x1000u, 0u) == ERROR_INVALID_PARAMETER);
        CHECK(pCheckCollW((LPCWSTR)(uintptr_t)0x1000u, 0u) == ERROR_INVALID_PARAMETER);

        CHECK(pCheckCollA("", 0u) == ERROR_INVALID_NAME);
        CHECK(pCheckCollUtf8("bad..names107.invalid", 0u) == ERROR_INVALID_NAME);
        CHECK(pCheckCollW(L"", 0u) == ERROR_INVALID_NAME);
        CHECK(pCheckCollA("bad?.names107.invalid", 0u) == DNS_ERR_INVALID_CHAR_VAL);
        CHECK(pCheckCollW(L"bad?.names107.invalid", 0u) == DNS_ERR_INVALID_CHAR_VAL);

        static const char bad_u8_name[] = "\xFF.names107.invalid";
        CHECK(pCheckCollUtf8(bad_u8_name, 0u) == ERROR_INVALID_NAME);

        /* Unregistered local name -> no collision for fOptions 0, 1, 2. */
        CHECK(pCheckCollA("free.names107.invalid", 0u) == ERROR_SUCCESS);
        CHECK(pCheckCollUtf8("free.names107.invalid", 1u) == ERROR_SUCCESS);
        CHECK(pCheckCollW(L"free.names107.invalid", 2u) == ERROR_SUCCESS);

        /* Discover local adapter IPv4 addresses via DnsGetIpAddressInfoList. */
        void *addr_list = NULL;
        DWORD addr_count = pGetIpAddrInfo(&addr_list);
        DWORD local_ip = 0u;
        int has_local_ip = 0;

        DWORD candidates[3] = {
            make_ip4_nbo(192, 0, 2, 77),
            make_ip4_nbo(198, 51, 100, 77),
            make_ip4_nbo(203, 0, 113, 77)
        };
        DWORD foreign_ip = candidates[0];
        if (addr_count > 0u && addr_list != NULL) {
            local_ip = rd_u32_unaligned(addr_list);
            has_local_ip = 1;
            for (int c = 0; c < 3; c++) {
                int matched = 0;
                for (DWORD i = 0; i < addr_count; i++) {
                    DWORD entry_ip = rd_u32_unaligned((const BYTE *)addr_list + (size_t)i * 8u);
                    if (entry_ip == candidates[c]) {
                        matched = 1;
                        break;
                    }
                }
                if (!matched) {
                    foreign_ip = candidates[c];
                    break;
                }
            }
            pDnsFree(addr_list, DNS_FREE_FLAT_VAL);
        }

        /* Foreign local A record -> collides under fOptions 0, 1, and 2. */
        local_dns_a_rec_64 foreign_rec;
        memset(&foreign_rec, 0, sizeof(foreign_rec));
        foreign_rec.pName = "foreign.names107.invalid";
        foreign_rec.wType = DNS_TYPE_A_VAL;
        foreign_rec.wDataLength = 4u;
        foreign_rec.dwTtl = 60u;
        foreign_rec.IpAddress = foreign_ip;
        CHECK(pReplaceA(&foreign_rec, 0u, NULL, NULL, NULL) == ERROR_SUCCESS);

        CHECK(pCheckCollA("foreign.names107.invalid", 0u) == DNS_ERR_YXRRSET_VAL);
        CHECK(pCheckCollUtf8("FOREIGN.NAMES107.INVALID.", 1u) == DNS_ERR_YXRRSET_VAL);
        CHECK(pCheckCollW(L"foreign.names107.invalid", 2u) == DNS_ERR_YXRRSET_VAL);

        /* Local CNAME record -> collides under both fOptions 0 and 1. */
        local_dns_cname_rec_64 cname_rec;
        memset(&cname_rec, 0, sizeof(cname_rec));
        cname_rec.pName = "alias.names107.invalid";
        cname_rec.wType = DNS_TYPE_CNAME_VAL;
        cname_rec.wDataLength = 8u;
        cname_rec.dwTtl = 60u;
        cname_rec.pNameHost = "target.names107.invalid";
        CHECK(pReplaceA(&cname_rec, 0u, NULL, NULL, NULL) == ERROR_SUCCESS);

        CHECK(pCheckCollA("alias.names107.invalid", 0u) == DNS_ERR_YXRRSET_VAL);
        CHECK(pCheckCollUtf8("alias.names107.invalid", 1u) == DNS_ERR_YXRRSET_VAL);
        CHECK(pCheckCollW(L"ALIAS.NAMES107.INVALID.", 1u) == DNS_ERR_YXRRSET_VAL);

        /* Self-owned local A record -> collides for 0/2, passes for 1; adding
         * a foreign IP flips fOptions == 1 to collision. */
        if (has_local_ip) {
            local_dns_a_rec_64 self_rec;
            memset(&self_rec, 0, sizeof(self_rec));
            self_rec.pName = "self.names107.invalid";
            self_rec.wType = DNS_TYPE_A_VAL;
            self_rec.wDataLength = 4u;
            self_rec.dwTtl = 60u;
            self_rec.IpAddress = local_ip;
            CHECK(pReplaceA(&self_rec, 0u, NULL, NULL, NULL) == ERROR_SUCCESS);

            static const WCHAR self_w[] = L"SELF.NAMES107.INVALID.";
            BYTE odd_self_w[sizeof(self_w) + 2];
            memset(odd_self_w, 0x44, sizeof(odd_self_w));
            memcpy(odd_self_w + 1, self_w, sizeof(self_w));

            CHECK(pCheckCollA("self.names107.invalid", 0u) == DNS_ERR_YXRRSET_VAL);
            CHECK(pCheckCollUtf8("self.names107.invalid", 1u) == ERROR_SUCCESS);
            CHECK(pCheckCollW((LPCWSTR)(const void *)(odd_self_w + 1), 1u) == ERROR_SUCCESS);
            CHECK(pCheckCollUtf8("self.names107.invalid", 2u) == DNS_ERR_YXRRSET_VAL);
            CHECK(odd_self_w[0] == 0x44u && odd_self_w[sizeof(odd_self_w) - 1] == 0x44u);

            local_dns_a_rec_64 extra_foreign;
            memset(&extra_foreign, 0, sizeof(extra_foreign));
            extra_foreign.pName = "self.names107.invalid";
            extra_foreign.wType = DNS_TYPE_A_VAL;
            extra_foreign.wDataLength = 4u;
            extra_foreign.dwTtl = 60u;
            extra_foreign.IpAddress = foreign_ip;
            CHECK(pModifyA(&extra_foreign, NULL, 0u, NULL, NULL, NULL) == ERROR_SUCCESS);

            CHECK(pCheckCollUtf8("self.names107.invalid", 1u) == DNS_ERR_YXRRSET_VAL);
            CHECK(pCheckCollW(L"self.names107.invalid", 1u) == DNS_ERR_YXRRSET_VAL);
        }

        CHECK(GetLastError() == sentinel);
        CHECK(pRemoveRegs() == ERROR_SUCCESS);
    }

    CHECK(FreeLibrary(dns));
    puts("PASS zero_names107");
    return 0;
}
