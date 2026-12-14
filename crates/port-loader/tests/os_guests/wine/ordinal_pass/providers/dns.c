#undef _WIN32_WINNT
#include "check.h"

typedef struct {
    void *pNext;
    void *pName;
    WORD wType;
    WORD wDataLength;
    DWORD Flags;
    DWORD dwTtl;
    DWORD dwReserved;
} dns_record_hdr;

typedef void *(WINAPI *alloc_rec_fn)(WORD);
typedef void (WINAPI *dns_free_fn)(void *, DWORD);
typedef LONG (WINAPI *map_rcode_fn)(BYTE);
typedef DWORD (WINAPI *is_rcode_fn)(LONG);
typedef LPCSTR (WINAPI *status_str_fn)(LONG);
typedef BOOL (WINAPI *is_mb_fn)(WORD);
typedef BOOL (WINAPI *valid_txt_fn)(WORD, WORD);
typedef LPCSTR (WINAPI *str_for_type_fn)(WORD);
typedef WORD (WINAPI *type_for_name_fn)(LPCSTR, INT);
typedef char *(WINAPI *write_rev_fn)(char *, DWORD);
typedef char *(WINAPI *create_rev_fn)(DWORD);
typedef DWORD (WINAPI *cmp_ex_a_fn)(LPCSTR, LPCSTR, DWORD);
typedef DWORD (WINAPI *cmp_ex_w_fn)(LPCWSTR, LPCWSTR, DWORD);
typedef DWORD (WINAPI *buf_len_fn)(const void *, DWORD, DWORD, DWORD);
typedef DWORD (WINAPI *copy_str_ex_fn)(void *, const void *, DWORD, DWORD, DWORD);
typedef void *(WINAPI *alloc_str_ex_fn)(const void *, DWORD, DWORD, DWORD);
typedef char *(WINAPI *create_str_fn)(const char *, DWORD);
typedef DWORD (WINAPI *name_copy_fn)(void *, DWORD *, const void *, DWORD, DWORD, DWORD);
typedef char *(WINAPI *std_name_fn)(const char *, DWORD, DWORD);

#define GET(type, var, symbol) \
    type var = (type)(void *)GetProcAddress(dns, #symbol); \
    CHECK(var)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE dns = LoadLibraryW(L"dnsapi.dll");
    CHECK(dns);

    GET(alloc_rec_fn, alloc_rec, DnsAllocateRecord);
    GET(dns_free_fn, dns_free, DnsFree);
    GET(map_rcode_fn, map_rcode, DnsMapRcodeToStatus);
    GET(is_rcode_fn, is_rcode, DnsIsStatusRcode);
    GET(status_str_fn, status_str, DnsStatusString);
    GET(is_mb_fn, is_mailbox, DnsIsAMailboxType);
    GET(valid_txt_fn, valid_txt, DnsIsStringCountValidForTextType);
    GET(str_for_type_fn, str_for_type, DnsRecordStringForType);
    GET(str_for_type_fn, str_for_writable, DnsRecordStringForWritableType);
    GET(type_for_name_fn, type_for_name, DnsRecordTypeForName);
    GET(write_rev_fn, write_rev, DnsWriteReverseNameStringForIpAddress);
    GET(create_rev_fn, create_rev, DnsCreateReverseNameStringForIpAddress);
    GET(cmp_ex_a_fn, cmp_a, DnsNameCompareEx_A);
    GET(cmp_ex_a_fn, cmp_u8, DnsNameCompareEx_UTF8);
    GET(cmp_ex_w_fn, cmp_w, DnsNameCompareEx_W);
    GET(buf_len_fn, buf_len, DnsGetBufferLengthForStringCopy);
    GET(copy_str_ex_fn, copy_ex, DnsCopyStringEx);
    GET(alloc_str_ex_fn, alloc_str_ex, DnsStringCopyAllocateEx);
    GET(create_str_fn, create_str, DnsCreateStringCopy);
    GET(name_copy_fn, name_copy, DnsNameCopy);
    GET(alloc_str_ex_fn, name_alloc, DnsNameCopyAllocate);
    GET(std_name_fn, std_name, DnsCreateStandardDnsNameCopy);

    /* DnsAllocateRecord + DnsFree ownership */
    dns_record_hdr *rec = (dns_record_hdr *)alloc_rec(24);
    CHECK(rec != NULL);
    CHECK(rec->pNext == NULL && rec->pName == NULL && rec->wType == 0 && rec->wDataLength == 24);
    dns_free(rec, 0);

    /* RCODE / status conversion */
    CHECK(map_rcode(0) == 0 && is_rcode(0) == 0);
    CHECK(map_rcode(3) == 9003 && is_rcode(9003) == 3);
    CHECK(map_rcode(16) == 9016 && is_rcode(9016) == 16);
    CHECK(map_rcode(15) == 9504 && is_rcode(9504) == 0);
    CHECK(strcmp(status_str(9003), "DNS_ERROR_RCODE_NAME_ERROR") == 0);
    CHECK(strcmp(status_str(9501), "DNS_INFO_NO_RECORDS") == 0);
    CHECK(strcmp(status_str(777777), "DNS_STATUS_UNKNOWN") == 0);

    /* Type predicates and mnemonic tables */
    CHECK(is_mailbox(7) && is_mailbox(8) && is_mailbox(9) && !is_mailbox(1));
    CHECK(valid_txt(16, 1) && !valid_txt(16, 0));
    CHECK(valid_txt(13, 2) && !valid_txt(13, 1));
    CHECK(valid_txt(20, 1) && valid_txt(20, 2) && !valid_txt(20, 3));
    CHECK(valid_txt(19, 1) && !valid_txt(19, 2));
    CHECK(strcmp(str_for_type(28), "AAAA") == 0);
    CHECK(strcmp(str_for_type(255), "ALL") == 0);
    CHECK(str_for_writable(255) == NULL && str_for_writable(41) == NULL);
    CHECK(strcmp(str_for_writable(33), "SRV") == 0);
    CHECK(type_for_name("aaaa", 0) == 28);
    CHECK(type_for_name("txtZZZZ", 3) == 16);
    CHECK(type_for_name("NBSTAT", 0) == 0xff02);
    CHECK(type_for_name("TYPE257", 0) == 257);
    CHECK(type_for_name(NULL, 0) == 0 && type_for_name("A", -1) == 0);

    /* IPv4 reverse lookup formatting (unaligned + heap ownership) */
    BYTE ip_bytes[4] = {192, 0, 2, 42};
    DWORD ip4 = 0;
    memcpy(&ip4, ip_bytes, 4);
    BYTE rev_raw[64];
    memset(rev_raw, 0x5a, sizeof(rev_raw));
    char *rev_end = write_rev((char *)(rev_raw + 1), ip4);
    CHECK(rev_end != NULL);
    CHECK(rev_raw[0] == 0x5a);
    CHECK(strcmp((char *)(rev_raw + 1), "42.2.0.192.in-addr.arpa.") == 0);
    CHECK((size_t)(rev_end - (char *)(rev_raw + 1)) == 24);
    CHECK(write_rev(NULL, ip4) == NULL);
    char *rev_heap = create_rev(ip4);
    CHECK(rev_heap != NULL && strcmp(rev_heap, "42.2.0.192.in-addr.arpa.") == 0);
    dns_free(rev_heap, 0);

    /* Hierarchical DNS name comparison */
    CHECK(cmp_a("Example.COM.", "example.com", 0) == 1);
    CHECK(cmp_u8("example.com", "a.b.example.com.", 0) == 2);
    CHECK(cmp_u8("sub.example.com", "example.com", 0) == 3);
    CHECK(cmp_a("a.example.com", "b.example.com", 0) == 0);
    CHECK(cmp_a("bad..name", "example.com", 0) == 4);
    CHECK(cmp_a(NULL, "example.com", 0) == 4);
    CHECK(cmp_w(L"EXAMPLE.TEST", L"node.example.test.", 0) == 2);

    /* Charset string/name conversion with unaligned buffers and length slots */
    CHECK(buf_len("Host.Test", 0, 2, 1) == 20);
    CHECK(buf_len(NULL, 0, 2, 1) == 0);
    BYTE wide_raw[64];
    memset(wide_raw, 0x33, sizeof(wide_raw));
    CHECK(copy_ex(wide_raw + 1, "Host.Test", 0, 2, 1) == 20);
    CHECK(wide_raw[0] == 0x33);

    BYTE len_raw[8];
    DWORD *unaligned_len = (DWORD *)(len_raw + 1);
    DWORD small = 4;
    memcpy(unaligned_len, &small, 4);
    char narrow_out[32];
    CHECK(name_copy(narrow_out, unaligned_len, wide_raw + 1, 0, 1, 2) == 0);
    CHECK(GetLastError() == ERROR_MORE_DATA);
    DWORD req = 0;
    memcpy(&req, unaligned_len, 4);
    CHECK(req == 10);
    CHECK(name_copy(narrow_out, unaligned_len, wide_raw + 1, 0, 1, 2) == 10);
    CHECK(strcmp(narrow_out, "Host.Test") == 0);

    char *dup = create_str("alpha-beta", 5);
    CHECK(dup != NULL && strcmp(dup, "alpha") == 0);
    dns_free(dup, 0);

    void *alloc_a = alloc_str_ex(wide_raw + 1, 0, 1, 3);
    CHECK(alloc_a != NULL && strcmp((char *)alloc_a, "Host.Test") == 0);
    dns_free(alloc_a, 0);

    WCHAR *alloc_w = (WCHAR *)name_alloc("Svc.Local", 0, 2, 1);
    CHECK(alloc_w != NULL && wcscmp(alloc_w, L"Svc.Local") == 0);
    dns_free(alloc_w, 0);

    char *canon = std_name("MIXED.Case.TEST.", 0, 0);
    CHECK(canon != NULL && strcmp(canon, "mixed.case.test.") == 0);
    dns_free(canon, 0);
    CHECK(std_name("bad..name", 0, 0) == NULL);

    puts("PASS dns");
    return 0;
}
