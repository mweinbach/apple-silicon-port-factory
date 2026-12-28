// Dynamic Win64 guest test for offline guest-data dnsapi.dll exports:
// DnsGetDomainName, DnsGetPrimaryDomainName_A, DnsIpv6AddressToString,
// DnsIpv6StringToAddress, DnsRecordBuild_UTF8, DnsRecordBuild_W.
#undef _WIN32_WINNT
#include "check.h"
#include <stdint.h>
#include <string.h>

typedef char *(WINAPI *DnsGetDomainNameFn)(const char *);
typedef char *(WINAPI *DnsGetPrimaryDomainNameAFn)(void);
typedef char *(WINAPI *DnsIpv6AddressToStringFn)(char *, const BYTE *);
typedef BOOL (WINAPI *DnsIpv6StringToAddressFn)(BYTE *, const char *, DWORD);
typedef void *(WINAPI *DnsRecordBuildUtf8Fn)(
    void *, const char *, WORD, BOOL, BYTE, int, const char *const *);
typedef void *(WINAPI *DnsRecordBuildWFn)(
    void *, const WCHAR *, WORD, BOOL, BYTE, int, const WCHAR *const *);
typedef void (WINAPI *DnsFreeFn)(void *, DWORD);

typedef LONG (WINAPI *RegCreateKeyExWFn)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, HKEY *, DWORD *);
typedef LONG (WINAPI *RegOpenKeyExWFn)(HKEY, LPCWSTR, DWORD, REGSAM, HKEY *);
typedef LONG (WINAPI *RegSetValueExWFn)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *RegDeleteValueWFn)(HKEY, LPCWSTR);
typedef LONG (WINAPI *RegCloseKeyFn)(HKEY);

typedef struct {
    void *pNext;
    void *pName;
    WORD wType;
    WORD wDataLength;
    DWORD Flags;
    DWORD dwTtl;
    DWORD dwReserved;
} dns_rec_hdr;

typedef struct {
    void *pFirstRR;
    void *pLastRR;
} dns_rrset;

#define DNS_TYPE_A_VAL      0x0001u
#define DNS_TYPE_NS_VAL     0x0002u
#define DNS_TYPE_CNAME_VAL  0x0005u
#define DNS_TYPE_SOA_VAL    0x0006u
#define DNS_TYPE_PTR_VAL    0x000Cu
#define DNS_TYPE_MINFO_VAL  0x000Eu
#define DNS_TYPE_MX_VAL     0x000Fu
#define DNS_TYPE_TEXT_VAL   0x0010u
#define DNS_TYPE_AAAA_VAL   0x001Cu
#define DNS_TYPE_SRV_VAL    0x0021u
#define DNS_TYPE_NAPTR_VAL  0x0023u
#define DNS_TYPE_DNAME_VAL  0x0027u
#define DNS_TYPE_DS_VAL     0x002Bu
#define DNS_TYPE_WINS_VAL   0xFF01u
#define DNS_TYPE_WINSR_VAL  0xFF02u

#define DNS_ERR_INVALID_TYPE 9551UL
#define DNS_FLAG_DELETE      0x00000004UL
#define DNS_FLAG_CS_WIDE     0x00000008UL
#define DNS_FLAG_CS_UTF8     0x00000018UL

static WORD rd_u16(const void *base, size_t off) {
    WORD v = 0;
    memcpy(&v, (const BYTE *)base + off, sizeof(v));
    return v;
}

static DWORD rd_u32(const void *base, size_t off) {
    DWORD v = 0;
    memcpy(&v, (const BYTE *)base + off, sizeof(v));
    return v;
}

static void *rd_ptr(const void *base, size_t off) {
    void *p = NULL;
    memcpy(&p, (const BYTE *)base + off, sizeof(p));
    return p;
}

static void set_reg_w(
    RegCreateKeyExWFn pCreate,
    RegSetValueExWFn pSet,
    RegCloseKeyFn pClose,
    LPCWSTR subkey,
    LPCWSTR name,
    LPCWSTR value
) {
    HKEY hk = NULL;
    LONG rc = pCreate(HKEY_LOCAL_MACHINE, subkey, 0, NULL, 0, KEY_WRITE, NULL, &hk, NULL);
    if (rc == ERROR_SUCCESS && hk != NULL) {
        DWORD cb = (DWORD)((wcslen(value) + 1) * sizeof(WCHAR));
        (void)pSet(hk, name, 0, REG_SZ, (const BYTE *)value, cb);
        (void)pClose(hk);
    }
}

static void del_reg_w(
    RegOpenKeyExWFn pOpen,
    RegDeleteValueWFn pDel,
    RegCloseKeyFn pClose,
    LPCWSTR subkey,
    LPCWSTR name
) {
    HKEY hk = NULL;
    if (pOpen(HKEY_LOCAL_MACHINE, subkey, 0, KEY_WRITE, &hk) == ERROR_SUCCESS && hk != NULL) {
        (void)pDel(hk, name);
        (void)pClose(hk);
    }
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE dns = LoadLibraryW(L"dnsapi.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(k32 != NULL && dns != NULL && adv != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(dns) && is_port_builtin(adv));

    DnsGetDomainNameFn pGetDomainName =
        (DnsGetDomainNameFn)(void *)GetProcAddress(dns, "DnsGetDomainName");
    DnsGetPrimaryDomainNameAFn pGetPrimaryDomainA =
        (DnsGetPrimaryDomainNameAFn)(void *)GetProcAddress(dns, "DnsGetPrimaryDomainName_A");
    DnsIpv6AddressToStringFn pIpv6ToStr =
        (DnsIpv6AddressToStringFn)(void *)GetProcAddress(dns, "DnsIpv6AddressToString");
    DnsIpv6StringToAddressFn pStrToIpv6 =
        (DnsIpv6StringToAddressFn)(void *)GetProcAddress(dns, "DnsIpv6StringToAddress");
    DnsRecordBuildUtf8Fn pBuildUtf8 =
        (DnsRecordBuildUtf8Fn)(void *)GetProcAddress(dns, "DnsRecordBuild_UTF8");
    DnsRecordBuildWFn pBuildW =
        (DnsRecordBuildWFn)(void *)GetProcAddress(dns, "DnsRecordBuild_W");
    DnsFreeFn pDnsFree =
        (DnsFreeFn)(void *)GetProcAddress(dns, "DnsFree");

    CHECK(pGetDomainName != NULL);
    CHECK(pGetPrimaryDomainA != NULL);
    CHECK(pIpv6ToStr != NULL);
    CHECK(pStrToIpv6 != NULL);
    CHECK(pBuildUtf8 != NULL);
    CHECK(pBuildW != NULL);
    CHECK(pDnsFree != NULL);

    RegCreateKeyExWFn pRegCreate =
        (RegCreateKeyExWFn)(void *)GetProcAddress(adv, "RegCreateKeyExW");
    RegOpenKeyExWFn pRegOpen =
        (RegOpenKeyExWFn)(void *)GetProcAddress(adv, "RegOpenKeyExW");
    RegSetValueExWFn pRegSet =
        (RegSetValueExWFn)(void *)GetProcAddress(adv, "RegSetValueExW");
    RegDeleteValueWFn pRegDel =
        (RegDeleteValueWFn)(void *)GetProcAddress(adv, "RegDeleteValueW");
    RegCloseKeyFn pRegClose =
        (RegCloseKeyFn)(void *)GetProcAddress(adv, "RegCloseKey");
    CHECK(pRegCreate && pRegOpen && pRegSet && pRegDel && pRegClose);

    const DWORD sentinel_err = 0x24681357UL;

    /* 1. DnsGetDomainName */
    {
        static const char fqdn[] = "node1.sub.example.test";
        static const char trailing[] = "node1.example.";
        static const char leading[] = ".example.test";
        static const char dots[] = "..";

        SetLastError(sentinel_err);
        char *d1 = pGetDomainName(fqdn);
        CHECK(d1 == fqdn + 6);
        CHECK(strcmp(d1, "sub.example.test") == 0);

        char *d2 = pGetDomainName(trailing);
        CHECK(d2 == trailing + 6);
        CHECK(strcmp(d2, "example.") == 0);

        char *d3 = pGetDomainName(leading);
        CHECK(d3 == leading + 1);
        CHECK(strcmp(d3, "example.test") == 0);

        char *d4 = pGetDomainName(dots);
        CHECK(d4 == dots + 1);
        CHECK(strcmp(d4, ".") == 0);

        CHECK(pGetDomainName("host.") == NULL);
        CHECK(pGetDomainName(".") == NULL);
        CHECK(pGetDomainName("localhost") == NULL);
        CHECK(pGetDomainName("") == NULL);
        CHECK(pGetDomainName(NULL) == NULL);
        CHECK(pGetDomainName((const char *)(uintptr_t)0x1000u) == NULL);
        CHECK(GetLastError() == sentinel_err);
    }

    /* 2. DnsGetPrimaryDomainName_A (guest virtual registry only) */
    {
        static const WCHAR kNtPol[] = L"Software\\Policies\\Microsoft\\Windows NT\\DNSClient";
        static const WCHAR kSysPol[] = L"Software\\Policies\\Microsoft\\System\\DNSClient";
        static const WCHAR kTcpip[] = L"System\\CurrentControlSet\\Services\\Tcpip\\Parameters";

        del_reg_w(pRegOpen, pRegDel, pRegClose, kNtPol, L"PrimaryDomainName");
        del_reg_w(pRegOpen, pRegDel, pRegClose, kSysPol, L"PrimaryDNSSuffix");
        del_reg_w(pRegOpen, pRegDel, pRegClose, kTcpip, L"Domain");

        SetLastError(0);
        CHECK(pGetPrimaryDomainA() == NULL);
        CHECK(GetLastError() == ERROR_OUTOFMEMORY);

        set_reg_w(pRegCreate, pRegSet, pRegClose, kTcpip, L"Domain", L"");
        CHECK(pGetPrimaryDomainA() == NULL);

        set_reg_w(pRegCreate, pRegSet, pRegClose, kTcpip, L"Domain", L"corp.example");
        char *dom1 = pGetPrimaryDomainA();
        CHECK(dom1 != NULL && strcmp(dom1, "corp.example") == 0);
        pDnsFree(dom1, 0);

        set_reg_w(pRegCreate, pRegSet, pRegClose, kSysPol, L"PrimaryDNSSuffix", L"policy.example");
        char *dom2 = pGetPrimaryDomainA();
        CHECK(dom2 != NULL && strcmp(dom2, "policy.example") == 0);
        pDnsFree(dom2, 0);

        set_reg_w(pRegCreate, pRegSet, pRegClose, kNtPol, L"PrimaryDomainName", L"nt.example");
        char *dom3 = pGetPrimaryDomainA();
        CHECK(dom3 != NULL && strcmp(dom3, "nt.example") == 0);
        pDnsFree(dom3, 0);

        del_reg_w(pRegOpen, pRegDel, pRegClose, kNtPol, L"PrimaryDomainName");
        del_reg_w(pRegOpen, pRegDel, pRegClose, kSysPol, L"PrimaryDNSSuffix");
        del_reg_w(pRegOpen, pRegDel, pRegClose, kTcpip, L"Domain");
    }

    /* 3. DnsIpv6AddressToString & DnsIpv6StringToAddress */
    {
        static const BYTE v6_doc[16] = {
            0x20, 0x01, 0x0d, 0xb8, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x2a
        };
        static const BYTE v6_loop[16] = {
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1
        };
        static const BYTE v6_mapped[16] = {
            0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 192, 0, 2, 55
        };

        /* Odd-aligned input and output buffers. */
        BYTE in_raw[18];
        memset(in_raw, 0xAA, sizeof(in_raw));
        memcpy(in_raw + 1, v6_doc, 16);

        BYTE out_raw[64];
        memset(out_raw, 0x55, sizeof(out_raw));
        char *end = pIpv6ToStr((char *)(out_raw + 1), in_raw + 1);
        CHECK(end != NULL);
        CHECK(out_raw[0] == 0x55u);
        CHECK(*end == '\0');
        CHECK(strcmp((char *)(out_raw + 1), "2001:db8::2a") == 0);
        CHECK((size_t)(end - (char *)(out_raw + 1)) == 12u);

        /* Parse back into odd-aligned 16-byte buffer. */
        BYTE parsed_raw[18];
        memset(parsed_raw, 0xCC, sizeof(parsed_raw));
        CHECK(pStrToIpv6(parsed_raw + 1, (const char *)(out_raw + 1), 0u) == TRUE);
        CHECK(parsed_raw[0] == 0xCCu && parsed_raw[17] == 0xCCu);
        CHECK(memcmp(parsed_raw + 1, v6_doc, 16) == 0);

        /* Loopback + explicit length prefix before trailing garbage. */
        char loop_str[48];
        char *loop_end = pIpv6ToStr(loop_str, v6_loop);
        CHECK(loop_end != NULL && strcmp(loop_str, "::1") == 0 && (loop_end - loop_str) == 3);

        BYTE got_mapped[16];
        memset(got_mapped, 0, sizeof(got_mapped));
        static const char prefixed[] = "::ffff:192.0.2.55trailing";
        CHECK(pStrToIpv6(got_mapped, prefixed, 17u) == TRUE);
        CHECK(memcmp(got_mapped, v6_mapped, 16) == 0);

        /* Negative checks preserve destination buffer. */
        BYTE keep[16];
        memset(keep, 0x77, sizeof(keep));
        CHECK(pStrToIpv6(keep, prefixed, 0u) == FALSE);
        CHECK(pStrToIpv6(keep, "", 0u) == FALSE);
        CHECK(pStrToIpv6(keep, "not-an-ipv6", 0u) == FALSE);
        SetLastError(0);
        CHECK(pStrToIpv6(keep, "::1", 65u) == FALSE);
        CHECK(GetLastError() == ERROR_MORE_DATA);
        CHECK(pStrToIpv6(NULL, "::1", 0u) == FALSE);
        CHECK(pStrToIpv6(keep, NULL, 0u) == FALSE);
        CHECK(pStrToIpv6((BYTE *)(uintptr_t)0x1000u, "::1", 0u) == FALSE);
        CHECK(pStrToIpv6(keep, (const char *)(uintptr_t)0x1000u, 0u) == FALSE);
        for (size_t i = 0; i < 16; i++) {
            CHECK(keep[i] == 0x77u);
        }

        CHECK(pIpv6ToStr(NULL, v6_doc) == NULL);
        CHECK(pIpv6ToStr(loop_str, NULL) == NULL);
        CHECK(pIpv6ToStr((char *)(uintptr_t)0x1000u, v6_doc) == NULL);
        CHECK(pIpv6ToStr(loop_str, (const BYTE *)(uintptr_t)0x1000u) == NULL);
    }

    /* 4. DnsRecordBuild_UTF8: RRSet chaining, A, PTR, MX, SOA, TXT, NAPTR, DS, WINS, WINSR, empty */
    {
        dns_rrset rrset;
        rrset.pFirstRR = NULL;
        rrset.pLastRR = &rrset.pFirstRR;

        static const char owner[] = "svc.example.test";
        const char *a_argv[1] = { "198.51.100.7" };
        dns_rec_hdr *rec_a = (dns_rec_hdr *)pBuildUtf8(
            &rrset, owner, DNS_TYPE_A_VAL, TRUE, 1, 1, a_argv);
        CHECK(rec_a != NULL);
        CHECK(rec_a->pNext == NULL);
        CHECK(rec_a->pName == owner);
        CHECK(rec_a->wType == DNS_TYPE_A_VAL);
        CHECK(rec_a->wDataLength == 4u);
        CHECK(rec_a->Flags == (1UL | DNS_FLAG_CS_UTF8));
        const BYTE *ip_out = (const BYTE *)rec_a + 32;
        CHECK(ip_out[0] == 198 && ip_out[1] == 51 && ip_out[2] == 100 && ip_out[3] == 7);
        CHECK(rrset.pFirstRR == rec_a && rrset.pLastRR == rec_a);

        /* Second node in RRSet: empty delete record (fAdd=FALSE, Argc=0). */
        dns_rec_hdr *rec_del = (dns_rec_hdr *)pBuildUtf8(
            &rrset, owner, DNS_TYPE_AAAA_VAL, FALSE, 2, 0, NULL);
        CHECK(rec_del != NULL);
        CHECK(rec_a->pNext == rec_del);
        CHECK(rrset.pLastRR == rec_del);
        CHECK(rec_del->wType == DNS_TYPE_AAAA_VAL);
        CHECK(rec_del->wDataLength == 0u);
        CHECK(rec_del->Flags == (2UL | DNS_FLAG_DELETE | DNS_FLAG_CS_UTF8));

        pDnsFree(rec_a, 0);
        pDnsFree(rec_del, 0);

        /* Odd-aligned RRSet + odd-aligned Argv for TXT. */
        BYTE rr_raw[18];
        memset(rr_raw, 0xAA, sizeof(rr_raw));
        void *null_p = NULL;
        void *rr_ptr = rr_raw + 1;
        memcpy(rr_raw + 1, &null_p, sizeof(null_p));
        memcpy(rr_raw + 9, &rr_ptr, sizeof(rr_ptr));

        static const char txt1[] = "v=spf1";
        static const char txt2[] = "-all";
        BYTE argv_raw[18];
        memset(argv_raw, 0xBB, sizeof(argv_raw));
        const char *p1 = txt1;
        const char *p2 = txt2;
        memcpy(argv_raw + 1, &p1, sizeof(p1));
        memcpy(argv_raw + 9, &p2, sizeof(p2));

        dns_rec_hdr *rec_txt = (dns_rec_hdr *)pBuildUtf8(
            rr_ptr, owner, DNS_TYPE_TEXT_VAL, TRUE, 1, 2, (const char *const *)(void *)(argv_raw + 1));
        CHECK(rec_txt != NULL);
        CHECK(rec_txt->wDataLength == 24u);
        CHECK(rd_u32(rec_txt, 32) == 2u);
        CHECK(rd_ptr(rec_txt, 40) == txt1);
        CHECK(rd_ptr(rec_txt, 48) == txt2);
        CHECK(rd_ptr(rr_raw, 1) == rec_txt);
        CHECK(rr_raw[0] == 0xAAu && rr_raw[17] == 0xAAu);
        pDnsFree(rec_txt, 0);

        /* MX, SOA, DS, WINS, WINSR */
        static const char mx_host[] = "mail.example.test";
        const char *mx_argv[2] = { "15", mx_host };
        dns_rec_hdr *rec_mx = (dns_rec_hdr *)pBuildUtf8(
            NULL, owner, DNS_TYPE_MX_VAL, TRUE, 1, 2, mx_argv);
        CHECK(rec_mx != NULL && rec_mx->wDataLength == 16u);
        CHECK(rd_ptr(rec_mx, 32) == mx_host && rd_u16(rec_mx, 40) == 15u);
        pDnsFree(rec_mx, 0);

        static const char soa_ns[] = "ns1.example.test";
        static const char soa_admin[] = "hostmaster.example.test";
        const char *soa_argv[7] = { soa_ns, soa_admin, "2026121301", "3600", "900", "604800", "300" };
        dns_rec_hdr *rec_soa = (dns_rec_hdr *)pBuildUtf8(
            NULL, owner, DNS_TYPE_SOA_VAL, TRUE, 2, 7, soa_argv);
        CHECK(rec_soa != NULL && rec_soa->wDataLength == 40u);
        CHECK(rd_ptr(rec_soa, 32) == soa_ns && rd_ptr(rec_soa, 40) == soa_admin);
        CHECK(rd_u32(rec_soa, 48) == 2026121301UL && rd_u32(rec_soa, 64) == 300UL);
        pDnsFree(rec_soa, 0);

        const char *ds_argv[4] = { "0x1234", "13", "2", "01aBff" };
        dns_rec_hdr *rec_ds = (dns_rec_hdr *)pBuildUtf8(
            NULL, owner, DNS_TYPE_DS_VAL, TRUE, 1, 4, ds_argv);
        CHECK(rec_ds != NULL && rec_ds->wDataLength == 7u);
        CHECK(rd_u16(rec_ds, 32) == 0x1234u);
        CHECK(((const BYTE *)rec_ds)[34] == 13u && ((const BYTE *)rec_ds)[35] == 2u);
        CHECK(rd_u16(rec_ds, 36) == 3u);
        CHECK(((const BYTE *)rec_ds)[40] == 0x01u && ((const BYTE *)rec_ds)[41] == 0xABu && ((const BYTE *)rec_ds)[42] == 0xFFu);
        pDnsFree(rec_ds, 0);

        const char *wins_argv[5] = { "1", "2", "300", "10.0.0.1", "10.0.0.2" };
        dns_rec_hdr *rec_wins = (dns_rec_hdr *)pBuildUtf8(
            NULL, owner, DNS_TYPE_WINS_VAL, TRUE, 1, 5, wins_argv);
        CHECK(rec_wins != NULL && rec_wins->wDataLength == 24u);
        CHECK(rd_u32(rec_wins, 32) == 1u && rd_u32(rec_wins, 44) == 2u);
        CHECK(((const BYTE *)rec_wins)[48] == 10u && ((const BYTE *)rec_wins)[51] == 1u);
        CHECK(((const BYTE *)rec_wins)[52] == 10u && ((const BYTE *)rec_wins)[55] == 2u);
        pDnsFree(rec_wins, 0);

        static const char winsr_dom[] = "netbios.example.test";
        const char *winsr_argv[4] = { "1", "2", "300", winsr_dom };
        dns_rec_hdr *rec_winsr = (dns_rec_hdr *)pBuildUtf8(
            NULL, owner, DNS_TYPE_WINSR_VAL, TRUE, 1, 4, winsr_argv);
        CHECK(rec_winsr != NULL && rec_winsr->wDataLength == 24u);
        CHECK(rd_u32(rec_winsr, 40) == 300u && rd_ptr(rec_winsr, 48) == winsr_dom);
        pDnsFree(rec_winsr, 0);
    }

    /* 5. DnsRecordBuild_W: SRV, AAAA, CNAME, NAPTR, MINFO, errors */
    {
        static const WCHAR owner_w[] = L"_https._tcp.example.test";
        static const WCHAR target_w[] = L"web.example.test";
        const WCHAR *srv_argv[4] = { L"10", L"70000", L"443", target_w };
        dns_rec_hdr *rec_srv = (dns_rec_hdr *)pBuildW(
            NULL, owner_w, DNS_TYPE_SRV_VAL, TRUE, 3, 4, srv_argv);
        CHECK(rec_srv != NULL);
        CHECK(rec_srv->pName == owner_w);
        CHECK(rec_srv->wType == DNS_TYPE_SRV_VAL);
        CHECK(rec_srv->wDataLength == 16u);
        CHECK(rec_srv->Flags == (3UL | DNS_FLAG_CS_WIDE));
        CHECK(rd_ptr(rec_srv, 32) == target_w);
        CHECK(rd_u16(rec_srv, 40) == 10u);
        CHECK(rd_u16(rec_srv, 42) == 0xFFFFu);
        CHECK(rd_u16(rec_srv, 44) == 443u);
        pDnsFree(rec_srv, 0);

        const WCHAR *aaaa_argv[1] = { L"2001:db8::9" };
        dns_rec_hdr *rec_aaaa = (dns_rec_hdr *)pBuildW(
            NULL, owner_w, DNS_TYPE_AAAA_VAL, TRUE, 1, 1, aaaa_argv);
        CHECK(rec_aaaa != NULL && rec_aaaa->wDataLength == 16u);
        CHECK(((const BYTE *)rec_aaaa)[32] == 0x20u && ((const BYTE *)rec_aaaa)[47] == 0x09u);
        pDnsFree(rec_aaaa, 0);

        const WCHAR *cname_argv[1] = { target_w };
        dns_rec_hdr *rec_cn = (dns_rec_hdr *)pBuildW(
            NULL, owner_w, DNS_TYPE_CNAME_VAL, TRUE, 1, 1, cname_argv);
        CHECK(rec_cn != NULL && rec_cn->wDataLength == 8u && rd_ptr(rec_cn, 32) == target_w);
        pDnsFree(rec_cn, 0);

        static const WCHAR mbox1[] = L"rmail.example.test";
        static const WCHAR mbox2[] = L"email.example.test";
        const WCHAR *minfo_argv[2] = { mbox1, mbox2 };
        dns_rec_hdr *rec_mi = (dns_rec_hdr *)pBuildW(
            NULL, owner_w, DNS_TYPE_MINFO_VAL, TRUE, 1, 2, minfo_argv);
        CHECK(rec_mi != NULL && rec_mi->wDataLength == 16u);
        CHECK(rd_ptr(rec_mi, 32) == mbox1 && rd_ptr(rec_mi, 40) == mbox2);
        pDnsFree(rec_mi, 0);

        static const WCHAR nf[] = L"U";
        static const WCHAR ns[] = L"E2U+sip";
        static const WCHAR nr[] = L"!^.*$!sip:info@example.test!";
        static const WCHAR np[] = L".";
        const WCHAR *naptr_argv[6] = { L"100", L"50", nf, ns, nr, np };
        dns_rec_hdr *rec_naptr = (dns_rec_hdr *)pBuildW(
            NULL, owner_w, DNS_TYPE_NAPTR_VAL, TRUE, 1, 6, naptr_argv);
        CHECK(rec_naptr != NULL && rec_naptr->wDataLength == 40u);
        CHECK(rd_u16(rec_naptr, 32) == 100u && rd_u16(rec_naptr, 34) == 50u);
        CHECK(rd_ptr(rec_naptr, 40) == nf && rd_ptr(rec_naptr, 64) == np);
        pDnsFree(rec_naptr, 0);

        /* Error handling & pointer guards. */
        SetLastError(0);
        CHECK(pBuildW(NULL, owner_w, 0x1234u, TRUE, 1, 1, cname_argv) == NULL);
        CHECK(GetLastError() == DNS_ERR_INVALID_TYPE);

        SetLastError(0);
        CHECK(pBuildW(NULL, NULL, DNS_TYPE_A_VAL, TRUE, 1, 0, NULL) == NULL);
        CHECK(GetLastError() == ERROR_INVALID_DATA);

        SetLastError(0);
        CHECK(pBuildW(NULL, (LPCWSTR)(uintptr_t)0x1000u, DNS_TYPE_A_VAL, TRUE, 1, 0, NULL) == NULL);
        CHECK(GetLastError() == ERROR_INVALID_DATA);

        SetLastError(0);
        CHECK(pBuildW(NULL, owner_w, DNS_TYPE_A_VAL, TRUE, 1, -1, NULL) == NULL);
        CHECK(GetLastError() == ERROR_INVALID_DATA);

        const WCHAR *bad_ip_argv[1] = { L"999.0.0.1" };
        SetLastError(0);
        CHECK(pBuildW(NULL, owner_w, DNS_TYPE_A_VAL, TRUE, 1, 1, bad_ip_argv) == NULL);
        CHECK(GetLastError() == ERROR_INVALID_DATA);

        SetLastError(0);
        CHECK(pBuildW((void *)(uintptr_t)0x1000u, owner_w, DNS_TYPE_A_VAL, TRUE, 1, 0, NULL) == NULL);
        CHECK(GetLastError() == ERROR_INVALID_DATA);
    }

    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(dns));
    puts("PASS zero_addr54");
    return 0;
}
