// Dynamic Win64 guest test for verified WinINet W3C P3P 1.0 ordinal-only
// (-noname) streaming parser exports (crates/win32-rt/src/misc/wininet/inet132.rs):
//   #120 MapResourceToPolicy  (WinSDK 7.1A Winineti.h, MinGW @16, shdocvw 0x7e34f8e1)
//   #121 GetP3PPolicy         (WinSDK 7.1A Winineti.h, MinGW @16, shdocvw 0x7e34d8ae)
//   #122 FreeP3PObject        (WinSDK 7.1A Winineti.h, MinGW @4,  shdocvw 0x7e34f913)
//   #123 GetP3PRequestStatus  (WinSDK 7.1A Winineti.h, MinGW @4,  shdocvw 0x7e34d8f1)
//
// Strictly guest-local: uses WinINet URL cache entries and guest VFS file://
// documents only; zero external network requests.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define PAGE_STRIDE 0x4000u

#define P3P_SUCCESS_VAL      0
#define P3P_NO_POLICY_VAL    2
#define P3P_IN_PROGRESS_VAL  3
#define P3P_FAILED_VAL       4
#define P3P_NOT_FOUND_VAL    5
#define P3P_FORMAT_ERR_VAL   6
#define P3P_XML_ERROR_VAL    9
#define P3P_EXPIRED_VAL      10
#define P3P_ERROR_VAL        0xFF

#define NORMAL_CACHE_ENTRY_VAL 0x00000001u
#define WM_P3P_NOTIFY          (0x0400u + 0x32u)

typedef struct P3PResource {
    const char         *pszLocation;
    char               *pszVerb;
    const char         *pszP3PHeaderRef;
    const char         *pszLinkTagRef;
    struct P3PResource *pContainer;
} P3PResource;

typedef struct P3PSignal {
    HWND         hwnd;
    unsigned int message;
    HANDLE       hEvent;
    void        *pContext;
    void        *hRequest;
} P3PSignal;

_Static_assert(sizeof(P3PResource) == 40, "Win64 P3PResource size");
_Static_assert(offsetof(P3PResource, pszLocation) == 0, "pszLocation offset");
_Static_assert(offsetof(P3PResource, pszVerb) == 8, "pszVerb offset");
_Static_assert(offsetof(P3PResource, pszP3PHeaderRef) == 16, "pszP3PHeaderRef offset");
_Static_assert(offsetof(P3PResource, pszLinkTagRef) == 24, "pszLinkTagRef offset");
_Static_assert(offsetof(P3PResource, pContainer) == 32, "pContainer offset");

_Static_assert(sizeof(P3PSignal) == 40, "Win64 P3PSignal size");
_Static_assert(offsetof(P3PSignal, hwnd) == 0, "hwnd offset");
_Static_assert(offsetof(P3PSignal, message) == 8, "message offset");
_Static_assert(offsetof(P3PSignal, hEvent) == 16, "hEvent offset");
_Static_assert(offsetof(P3PSignal, pContext) == 24, "pContext offset");
_Static_assert(offsetof(P3PSignal, hRequest) == 32, "hRequest offset");

typedef int  (WINAPI *fn_MapResourceToPolicy)(const P3PResource *, char *, DWORD, P3PSignal *);
typedef int  (WINAPI *fn_GetP3PPolicy)(const char *, HANDLE, const WCHAR *, P3PSignal *);
typedef int  (WINAPI *fn_FreeP3PObject)(void *);
typedef int  (WINAPI *fn_GetP3PRequestStatus)(void *);

typedef BOOL (WINAPI *fn_CreateUrlCacheEntryA)(LPCSTR, DWORD, LPCSTR, LPSTR, DWORD);
typedef BOOL (WINAPI *fn_CommitUrlCacheEntryA)(LPCSTR, LPCSTR, FILETIME, FILETIME, DWORD, LPBYTE, DWORD, LPCSTR, LPCSTR);
typedef BOOL (WINAPI *fn_DeleteUrlCacheEntryA)(LPCSTR);

typedef HWND (WINAPI *fn_CreateWindowExW)(DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL (WINAPI *fn_DestroyWindow)(HWND);
typedef BOOL (WINAPI *fn_PeekMessageW)(LPMSG, HWND, UINT, UINT, UINT);

static fn_CreateUrlCacheEntryA g_CreateCacheA = NULL;
static fn_CommitUrlCacheEntryA g_CommitCacheA = NULL;
static fn_DeleteUrlCacheEntryA g_DeleteCacheA = NULL;

static int write_all_file(HANDLE h, const void *data, size_t len) {
    const uint8_t *p = (const uint8_t *)data;
    size_t off = 0;
    while (off < len) {
        DWORD chunk = (len - off > 4096u) ? 4096u : (DWORD)(len - off);
        DWORD written = 0;
        if (!WriteFile(h, p + off, chunk, &written, NULL) || written == 0) {
            return 0;
        }
        off += written;
    }
    return 1;
}

static int read_all_file(HANDLE h, char *buf, size_t cap, size_t *out_len) {
    LARGE_INTEGER zero = { 0 };
    if (!SetFilePointerEx(h, zero, NULL, FILE_BEGIN)) {
        return 0;
    }
    size_t total = 0;
    for (;;) {
        if (total + 1 >= cap) {
            return 0;
        }
        DWORD avail = (DWORD)(cap - 1 - total);
        if (avail > 4096u) {
            avail = 4096u;
        }
        DWORD got = 0;
        if (!ReadFile(h, buf + total, avail, &got, NULL)) {
            return 0;
        }
        if (got == 0) {
            break;
        }
        total += got;
    }
    buf[total] = '\0';
    if (out_len) {
        *out_len = total;
    }
    return 1;
}

static int commit_cache_doc(const char *url, const char *body, size_t body_len, FILETIME expires) {
    char local_path[260];
    memset(local_path, 0, sizeof(local_path));
    if (!g_CreateCacheA(url, (DWORD)body_len, NULL, local_path, 0)) {
        return 0;
    }
    HANDLE h = CreateFileA(
        local_path,
        GENERIC_WRITE,
        0,
        NULL,
        OPEN_EXISTING,
        FILE_ATTRIBUTE_NORMAL,
        NULL
    );
    if (h == INVALID_HANDLE_VALUE) {
        return 0;
    }
    int ok = write_all_file(h, body, body_len);
    CloseHandle(h);
    if (!ok) {
        return 0;
    }
    FILETIME now_ft = { 0, 0 };
    GetSystemTimeAsFileTime(&now_ft);
    return g_CommitCacheA(
        url,
        local_path,
        expires,
        now_ft,
        NORMAL_CACHE_ENTRY_VAL,
        NULL,
        0,
        NULL,
        NULL
    ) != 0;
}

static int write_guest_file(const char *win_path, const char *data, size_t len) {
    HANDLE h = CreateFileA(
        win_path,
        GENERIC_WRITE,
        FILE_SHARE_READ,
        NULL,
        CREATE_ALWAYS,
        FILE_ATTRIBUTE_NORMAL,
        NULL
    );
    if (h == INVALID_HANDLE_VALUE) {
        return 0;
    }
    int ok = write_all_file(h, data, len);
    CloseHandle(h);
    return ok;
}

static void win_path_to_file_url(const char *win_path, char *out, size_t cap) {
    size_t n = 0;
    const char *pfx = "file:///";
    while (pfx[n] && n + 1 < cap) {
        out[n] = pfx[n];
        n++;
    }
    for (size_t i = 0; win_path[i] && n + 1 < cap; ++i) {
        out[n++] = (win_path[i] == '\\') ? '/' : win_path[i];
    }
    out[n] = '\0';
}

typedef struct ThreadJob {
    fn_MapResourceToPolicy fn_map;
    fn_GetP3PRequestStatus fn_status;
    fn_FreeP3PObject       fn_free;
    HANDLE                 start_ev;
    const char            *url;
    const char            *verb;
    const char            *expected;
    int                    ok;
} ThreadJob;

static DWORD WINAPI p3p_worker(LPVOID param) {
    ThreadJob *job = (ThreadJob *)param;
    job->ok = 0;
    if (WaitForSingleObject(job->start_ev, 5000) != WAIT_OBJECT_0) {
        return 1;
    }
    HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    if (!ev) {
        return 1;
    }
    P3PResource res;
    memset(&res, 0, sizeof(res));
    res.pszLocation = job->url;
    res.pszVerb = (char *)job->verb;

    P3PSignal sig;
    memset(&sig, 0, sizeof(sig));
    sig.hEvent = ev;
    sig.pContext = job;

    char out[512];
    memset(out, 0xCC, sizeof(out));
    int rc = job->fn_map(&res, out, (DWORD)sizeof(out), &sig);
    if (rc == P3P_IN_PROGRESS_VAL
        && sig.hRequest != NULL
        && WaitForSingleObject(ev, 2000) == WAIT_OBJECT_0
        && job->fn_status(sig.hRequest) == P3P_SUCCESS_VAL
        && strcmp(out, job->expected) == 0
        && job->fn_free(sig.hRequest) == P3P_SUCCESS_VAL
        && job->fn_status(sig.hRequest) == P3P_ERROR_VAL) {
        job->ok = 1;
    }
    CloseHandle(ev);
    return job->ok ? 0 : 1;
}

int main(void) {
    HMODULE wininet = LoadLibraryA("wininet.dll");
    CHECK(wininet != NULL);

    // First probe scoped exception (#120 MapResourceToPolicy) before other new APIs.
    fn_MapResourceToPolicy pMap =
        (fn_MapResourceToPolicy)(void *)GetProcAddress(wininet, MAKEINTRESOURCEA(120));
    CHECK(pMap != NULL);
    SetLastError(0x1320BEEFu);
    CHECK(pMap(NULL, NULL, 0u, NULL) == P3P_ERROR_VAL);
    CHECK(GetLastError() == 0x1320BEEFu);

    fn_GetP3PPolicy pGet =
        (fn_GetP3PPolicy)(void *)GetProcAddress(wininet, MAKEINTRESOURCEA(121));
    fn_FreeP3PObject pFree =
        (fn_FreeP3PObject)(void *)GetProcAddress(wininet, MAKEINTRESOURCEA(122));
    fn_GetP3PRequestStatus pStatus =
        (fn_GetP3PRequestStatus)(void *)GetProcAddress(wininet, MAKEINTRESOURCEA(123));
    CHECK(pGet != NULL && pFree != NULL && pStatus != NULL);
    CHECK((void *)pMap != (void *)pGet);
    CHECK((void *)pGet != (void *)pFree);
    CHECK((void *)pFree != (void *)pStatus);

    // Ordinal-only (-noname) visibility must be preserved.
    CHECK(GetProcAddress(wininet, "MapResourceToPolicy") == NULL);
    CHECK(GetProcAddress(wininet, "GetP3PPolicy") == NULL);
    CHECK(GetProcAddress(wininet, "FreeP3PObject") == NULL);
    CHECK(GetProcAddress(wininet, "GetP3PRequestStatus") == NULL);

    g_CreateCacheA = (fn_CreateUrlCacheEntryA)(void *)GetProcAddress(wininet, "CreateUrlCacheEntryA");
    g_CommitCacheA = (fn_CommitUrlCacheEntryA)(void *)GetProcAddress(wininet, "CommitUrlCacheEntryA");
    g_DeleteCacheA = (fn_DeleteUrlCacheEntryA)(void *)GetProcAddress(wininet, "DeleteUrlCacheEntryA");
    CHECK(g_CreateCacheA && g_CommitCacheA && g_DeleteCacheA);

    HMODULE user32 = LoadLibraryA("user32.dll");
    CHECK(user32 != NULL);
    fn_CreateWindowExW pCreateWindowExW =
        (fn_CreateWindowExW)(void *)GetProcAddress(user32, "CreateWindowExW");
    fn_DestroyWindow pDestroyWindow =
        (fn_DestroyWindow)(void *)GetProcAddress(user32, "DestroyWindow");
    fn_PeekMessageW pPeekMessageW =
        (fn_PeekMessageW)(void *)GetProcAddress(user32, "PeekMessageW");
    CHECK(pCreateWindowExW && pDestroyWindow && pPeekMessageW);

    // 1. Guard-page (0x4000 stride) & PAGE_READONLY negative memory probes.
    uint8_t *pair = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pair != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(pair + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    uint8_t *ro_page = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    memset(ro_page, 0x5Au, 128u);
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));

    P3PResource valid_res;
    memset(&valid_res, 0, sizeof(valid_res));
    valid_res.pszLocation = "http://inet132.invalid/shop/cart";
    valid_res.pszVerb = (char *)"POST";

    memset(pair + PAGE_STRIDE - 8u, 0x6Bu, 8u);
    // The negative name lookups above set ERROR_PROC_NOT_FOUND.
    SetLastError(0x1320BEEFu);
    CHECK(pMap(&valid_res, (char *)(pair + PAGE_STRIDE), 64u, NULL) == P3P_ERROR_VAL);
    CHECK(pMap(&valid_res, (char *)(pair + PAGE_STRIDE - 4u), 64u, NULL) == P3P_ERROR_VAL);
    CHECK(pMap(&valid_res, (char *)ro_page, 64u, NULL) == P3P_ERROR_VAL);
    CHECK(pair[PAGE_STRIDE - 4u] == 0x6Bu && pair[PAGE_STRIDE - 1u] == 0x6Bu);
    CHECK(ro_page[0] == 0x5Au);

    char small_out[64];
    CHECK(pMap((const P3PResource *)(pair + PAGE_STRIDE), small_out, 64u, NULL) == P3P_ERROR_VAL);
    CHECK(pMap((const P3PResource *)(pair + PAGE_STRIDE - 16u), small_out, 64u, NULL) == P3P_ERROR_VAL);
    CHECK(pMap(&valid_res, small_out, 64u, (P3PSignal *)(pair + PAGE_STRIDE)) == P3P_ERROR_VAL);
    CHECK(pMap(&valid_res, small_out, 64u, (P3PSignal *)(pair + PAGE_STRIDE - 16u)) == P3P_ERROR_VAL);
    CHECK(pMap(&valid_res, small_out, 64u, (P3PSignal *)ro_page) == P3P_ERROR_VAL);

    // Unterminated location string running into PAGE_NOACCESS.
    memcpy(pair + PAGE_STRIDE - 8u, "http://a", 8u);
    P3PResource bad_loc;
    memset(&bad_loc, 0, sizeof(bad_loc));
    bad_loc.pszLocation = (const char *)(pair + PAGE_STRIDE - 8u);
    CHECK(pMap(&bad_loc, small_out, 64u, NULL) == P3P_ERROR_VAL);

    // Self-referential pContainer cycle must be rejected cleanly.
    P3PResource cyc_res = valid_res;
    cyc_res.pContainer = &cyc_res;
    CHECK(pMap(&cyc_res, small_out, 64u, NULL) == P3P_ERROR_VAL);

    // Invalid handles for #121/#122/#123.
    CHECK(pGet(NULL, INVALID_HANDLE_VALUE, NULL, NULL) == P3P_ERROR_VAL);
    CHECK(pGet("http://inet132.invalid/p.xml", NULL, NULL, NULL) == P3P_ERROR_VAL);
    CHECK(pGet("http://inet132.invalid/p.xml", INVALID_HANDLE_VALUE, NULL, NULL) == P3P_ERROR_VAL);
    CHECK(pGet("http://inet132.invalid/p.xml", (HANDLE)(uintptr_t)0x123456u, NULL, NULL) == P3P_ERROR_VAL);
    CHECK(pFree(NULL) == P3P_ERROR_VAL);
    CHECK(pFree((void *)(uintptr_t)0x50339999u) == P3P_ERROR_VAL);
    CHECK(pStatus(NULL) == P3P_ERROR_VAL);
    CHECK(pStatus((void *)(uintptr_t)0x50339999u) == P3P_ERROR_VAL);
    CHECK(GetLastError() == 0x1320BEEFu);

    // 2. Build multi-chunk (> 8 KiB) P3P 1.0 PRF and Policy XML documents in WinINet cache.
    static char prf_doc[12288];
    size_t prf_pos = 0;
    const char *prf_head =
        "\xEF\xBB\xBF<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n"
        "<META xmlns=\"http://www.w3.org/2002/01/P3Pv1\">\n"
        "  <POLICY-REFERENCES>\n"
        "    <EXPIRY max-age=\"86400\"/>\n";
    memcpy(prf_doc + prf_pos, prf_head, strlen(prf_head));
    prf_pos += strlen(prf_head);
    // Pad with XML comments across > 6 KiB so ReadUrlCacheEntryStream streams multiple chunks.
    const char *pad_comment = "    <!-- streaming chunk boundary padding 0123456789abcdef -->\n";
    for (int i = 0; i < 100; ++i) {
        size_t clen = strlen(pad_comment);
        memcpy(prf_doc + prf_pos, pad_comment, clen);
        prf_pos += clen;
    }
    const char *prf_tail =
        "    <POLICY-REF about=\"/p3p/policies.xml#checkout\">\n"
        "      <INCLUDE><![CDATA[/shop/*]]></INCLUDE>\n"
        "      <EXCLUDE>/shop/internal/*</EXCLUDE>\n"
        "      <METHOD>POST</METHOD>\n"
        "    </POLICY-REF>\n"
        "    <POLICY-REF about=\"../p3p/policies.xml#general\">\n"
        "      <INCLUDE>/*</INCLUDE>\n"
        "      <EXCLUDE>/unmatched/*</EXCLUDE>\n"
        "    </POLICY-REF>\n"
        "  </POLICY-REFERENCES>\n"
        "</META>\n";
    memcpy(prf_doc + prf_pos, prf_tail, strlen(prf_tail));
    prf_pos += strlen(prf_tail);

    static char pol_doc[12288];
    size_t pol_pos = 0;
    const char *pol_head =
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n"
        "<POLICIES xmlns=\"http://www.w3.org/2002/01/P3Pv1\">\n"
        "  <EXPIRY max-age=\"86400\"/>\n"
        "  <POLICY name=\"general\" discuri=\"http://inet132.invalid/privacy.html\">\n"
        "    <ENTITY><DATA-GROUP><DATA ref=\"#business.name\">Guest General &amp; Co</DATA></DATA-GROUP></ENTITY>\n"
        "    <ACCESS><nonident/></ACCESS>\n"
        "    <STATEMENT>\n"
        "      <CONSEQUENCE>Standard browsing</CONSEQUENCE>\n"
        "      <PURPOSE><current/></PURPOSE>\n"
        "      <RECIPIENT><ours/></RECIPIENT>\n"
        "      <RETENTION><no-retention/></RETENTION>\n"
        "    </STATEMENT>\n"
        "  </POLICY>\n";
    memcpy(pol_doc + pol_pos, pol_head, strlen(pol_head));
    pol_pos += strlen(pol_head);
    for (int i = 0; i < 100; ++i) {
        size_t clen = strlen(pad_comment);
        memcpy(pol_doc + pol_pos, pad_comment, clen);
        pol_pos += clen;
    }
    const char *pol_tail =
        "  <POLICY name=\"checkout\" discuri=\"http://inet132.invalid/checkout.html\" opturi=\"http://inet132.invalid/opt\">\n"
        "    <ENTITY><DATA-GROUP><DATA ref=\"#business.name\">Guest Checkout Inc</DATA></DATA-GROUP></ENTITY>\n"
        "    <ACCESS><contact-and-other/></ACCESS>\n"
        "    <STATEMENT>\n"
        "      <CONSEQUENCE>Order fulfillment</CONSEQUENCE>\n"
        "      <PURPOSE><current/><admin/></PURPOSE>\n"
        "      <RECIPIENT><ours/></RECIPIENT>\n"
        "      <RETENTION><stated-purpose/></RETENTION>\n"
        "    </STATEMENT>\n"
        "  </POLICY>\n"
        "</POLICIES>\n";
    memcpy(pol_doc + pol_pos, pol_tail, strlen(pol_tail));
    pol_pos += strlen(pol_tail);

    const char *url_prf = "http://inet132.invalid/w3c/p3p.xml";
    const char *url_hdr_prf = "http://inet132.invalid/custom/hdr_prf.xml";
    const char *url_pol = "http://inet132.invalid/p3p/policies.xml";
    const char *url_bad_xml = "http://inet132.invalid/w3c/bad.xml";
    const char *url_bad_fmt = "http://inet132.invalid/w3c/notp3p.xml";
    const char *url_exp_prf = "http://inet132.invalid/w3c/expired.xml";
    const char *url_exp_date = "http://inet132.invalid/w3c/expired_date.xml";

    const char *hdr_prf_xml =
        "<META><POLICY-REFERENCES>"
        "<POLICY-REF about=\"/p3p/policies.xml#header_win\"><INCLUDE>/hdr/*</INCLUDE></POLICY-REF>"
        "</POLICY-REFERENCES></META>";
    const char *bad_xml = "<META><POLICY-REFERENCES><POLICY-REF about=\"/a\"></META>";
    const char *bad_fmt = "<HTML><BODY>Not P3P</BODY></HTML>";
    const char *exp_prf =
        "<META><POLICY-REFERENCES><EXPIRY max-age=\"0\"/>"
        "<POLICY-REF about=\"/p3p/policies.xml#general\"><INCLUDE>/*</INCLUDE></POLICY-REF>"
        "</POLICY-REFERENCES></META>";
    const char *exp_date =
        "<META><POLICY-REFERENCES><EXPIRY date=\"Mon, 01 Jan 2001 00:00:00 GMT\"/>"
        "<POLICY-REF about=\"/p3p/policies.xml#general\"><INCLUDE>/*</INCLUDE></POLICY-REF>"
        "</POLICY-REFERENCES></META>";

    FILETIME zero_ft = { 0, 0 };
    CHECK(commit_cache_doc(url_prf, prf_doc, prf_pos, zero_ft));
    CHECK(commit_cache_doc(url_hdr_prf, hdr_prf_xml, strlen(hdr_prf_xml), zero_ft));
    CHECK(commit_cache_doc(url_pol, pol_doc, pol_pos, zero_ft));
    CHECK(commit_cache_doc(url_bad_xml, bad_xml, strlen(bad_xml), zero_ft));
    CHECK(commit_cache_doc(url_bad_fmt, bad_fmt, strlen(bad_fmt), zero_ft));
    CHECK(commit_cache_doc(url_exp_prf, exp_prf, strlen(exp_prf), zero_ft));
    CHECK(commit_cache_doc(url_exp_date, exp_date, strlen(exp_date), zero_ft));

    // 3. Odd-aligned (+1 byte) P3PResource and output buffer with sentinel guards.
    uint8_t unaligned_res_buf[sizeof(P3PResource) + 2u];
    memset(unaligned_res_buf, 0xA5, sizeof(unaligned_res_buf));
    memcpy(unaligned_res_buf + 1u, &valid_res, sizeof(P3PResource));

    uint8_t odd_out[260];
    memset(odd_out, 0xAA, sizeof(odd_out));
    SetLastError(0x1320BEEFu);
    CHECK(pMap((const P3PResource *)(unaligned_res_buf + 1u), (char *)(odd_out + 1u), 256u, NULL)
          == P3P_SUCCESS_VAL);
    CHECK(odd_out[0] == 0xAA && odd_out[259] == 0xAA);
    CHECK(strcmp((char *)(odd_out + 1u), "http://inet132.invalid/p3p/policies.xml#checkout") == 0);
    CHECK(GetLastError() == 0x1320BEEFu);

    // Insufficient output buffer -> P3P_ERROR without touching beyond cap.
    uint8_t tiny_out[16];
    memset(tiny_out, 0xEE, sizeof(tiny_out));
    CHECK(pMap(&valid_res, (char *)(tiny_out + 1u), 8u, NULL) == P3P_ERROR_VAL);
    CHECK(tiny_out[0] == 0xEE && tiny_out[9] == 0xEE);

    // EXCLUDE overrides INCLUDE; GET skips POST-only rule; /unmatched/* -> P3P_NoPolicy.
    P3PResource res_ex = valid_res;
    res_ex.pszLocation = "http://inet132.invalid/shop/internal/secret";
    char out_buf[512];
    CHECK(pMap(&res_ex, out_buf, (DWORD)sizeof(out_buf), NULL) == P3P_SUCCESS_VAL);
    CHECK(strcmp(out_buf, "http://inet132.invalid/p3p/policies.xml#general") == 0);

    P3PResource res_get = valid_res;
    res_get.pszVerb = (char *)"GET";
    CHECK(pMap(&res_get, out_buf, (DWORD)sizeof(out_buf), NULL) == P3P_SUCCESS_VAL);
    CHECK(strcmp(out_buf, "http://inet132.invalid/p3p/policies.xml#general") == 0);

    P3PResource res_none = valid_res;
    res_none.pszLocation = "http://inet132.invalid/unmatched/page";
    out_buf[0] = 'X';
    CHECK(pMap(&res_none, out_buf, (DWORD)sizeof(out_buf), NULL) == P3P_NO_POLICY_VAL);
    CHECK(out_buf[0] == '\0');

    // P3P header `policyref="..."` takes precedence over link tag and well-known /w3c/p3p.xml.
    P3PResource res_hdr;
    memset(&res_hdr, 0, sizeof(res_hdr));
    res_hdr.pszLocation = "http://inet132.invalid/hdr/item";
    res_hdr.pszP3PHeaderRef = "P3P: policyref=\"/custom/hdr_prf.xml\", CP=\"NOI DSP\"";
    res_hdr.pszLinkTagRef = "/w3c/bad.xml";
    CHECK(pMap(&res_hdr, out_buf, (DWORD)sizeof(out_buf), NULL) == P3P_SUCCESS_VAL);
    CHECK(strcmp(out_buf, "http://inet132.invalid/p3p/policies.xml#header_win") == 0);

    // Negative XML / format / expiry / missing explicit PRF statuses.
    P3PResource res_neg;
    memset(&res_neg, 0, sizeof(res_neg));
    res_neg.pszLocation = "http://inet132.invalid/test";
    res_neg.pszP3PHeaderRef = "/w3c/bad.xml";
    CHECK(pMap(&res_neg, out_buf, (DWORD)sizeof(out_buf), NULL) == P3P_XML_ERROR_VAL);

    res_neg.pszP3PHeaderRef = "/w3c/notp3p.xml";
    CHECK(pMap(&res_neg, out_buf, (DWORD)sizeof(out_buf), NULL) == P3P_FORMAT_ERR_VAL);

    res_neg.pszP3PHeaderRef = "/w3c/expired.xml";
    CHECK(pMap(&res_neg, out_buf, (DWORD)sizeof(out_buf), NULL) == P3P_EXPIRED_VAL);

    res_neg.pszP3PHeaderRef = "/w3c/expired_date.xml";
    CHECK(pMap(&res_neg, out_buf, (DWORD)sizeof(out_buf), NULL) == P3P_EXPIRED_VAL);

    res_neg.pszP3PHeaderRef = "/w3c/does_not_exist.xml";
    res_neg.pszLocation = "http://no-wellknown.invalid/test";
    CHECK(pMap(&res_neg, out_buf, (DWORD)sizeof(out_buf), NULL) == P3P_NOT_FOUND_VAL);

    // 4. Guest-VFS file:// PRF + pContainer inheritance chain.
    char temp_dir[260];
    DWORD td_len = GetTempPathA((DWORD)sizeof(temp_dir), temp_dir);
    CHECK(td_len > 0u && td_len < 200u);

    char vfs_prf_path[260], vfs_pol_path[260], vfs_xsl_path[260];
    char out_raw_path[260], out_xsl_path[260], out_ro_path[260];
    snprintf(vfs_prf_path, sizeof(vfs_prf_path), "%sinet132_prf.xml", temp_dir);
    snprintf(vfs_pol_path, sizeof(vfs_pol_path), "%sinet132_pol.xml", temp_dir);
    snprintf(vfs_xsl_path, sizeof(vfs_xsl_path), "%sinet132_fmt.xsl", temp_dir);
    snprintf(out_raw_path, sizeof(out_raw_path), "%sinet132_raw.xml", temp_dir);
    snprintf(out_xsl_path, sizeof(out_xsl_path), "%sinet132_xsl.out", temp_dir);
    snprintf(out_ro_path, sizeof(out_ro_path), "%sinet132_ro.tmp", temp_dir);

    char vfs_prf_url[320], vfs_pol_url[320], vfs_xsl_url[320];
    win_path_to_file_url(vfs_prf_path, vfs_prf_url, sizeof(vfs_prf_url));
    win_path_to_file_url(vfs_pol_path, vfs_pol_url, sizeof(vfs_pol_url));
    win_path_to_file_url(vfs_xsl_path, vfs_xsl_url, sizeof(vfs_xsl_url));

    char vfs_prf_body[512];
    snprintf(
        vfs_prf_body,
        sizeof(vfs_prf_body),
        "<META><POLICY-REFERENCES><POLICY-REF about=\"%s#local\">"
        "<INCLUDE>/*</INCLUDE></POLICY-REF></POLICY-REFERENCES></META>",
        vfs_pol_url
    );
    const char *vfs_pol_body =
        "<POLICIES><POLICY name=\"local\" discuri=\"http://local.invalid/p\">"
        "<ENTITY><DATA-GROUP><DATA ref=\"#business.name\">VFS Entity</DATA></DATA-GROUP></ENTITY>"
        "<ACCESS><all/></ACCESS>"
        "<STATEMENT><CONSEQUENCE>Local test</CONSEQUENCE><PURPOSE><develop/></PURPOSE>"
        "<RECIPIENT><ours/></RECIPIENT><RETENTION><no-retention/></RETENTION></STATEMENT>"
        "</POLICY></POLICIES>";
    const char *vfs_xsl_body =
        "<xsl:stylesheet version=\"1.0\"><xsl:template match=\"/\">"
        "<p3p><name><xsl:value-of select=\"@name\"/></name>"
        "<org><xsl:value-of select=\"//DATA[@ref='#business.name']\"/></org>"
        "<access><xsl:value-of select=\"ACCESS\"/></access>"
        "<xsl:for-each select=\"//STATEMENT\"><stmt>"
        "<xsl:value-of select=\"CONSEQUENCE\"/>|<xsl:value-of select=\"PURPOSE\"/>"
        "</stmt></xsl:for-each></p3p></xsl:template></xsl:stylesheet>";

    CHECK(write_guest_file(vfs_prf_path, vfs_prf_body, strlen(vfs_prf_body)));
    CHECK(write_guest_file(vfs_pol_path, vfs_pol_body, strlen(vfs_pol_body)));
    CHECK(write_guest_file(vfs_xsl_path, vfs_xsl_body, strlen(vfs_xsl_body)));
    CHECK(write_guest_file(out_ro_path, "seed", 4u));

    P3PResource parent_res, child_res;
    memset(&parent_res, 0, sizeof(parent_res));
    memset(&child_res, 0, sizeof(child_res));
    parent_res.pszLocation = "http://parent-only.invalid/frame.html";
    parent_res.pszLinkTagRef = vfs_prf_url;
    child_res.pszLocation = "http://child-inherit.invalid/sub.js";
    child_res.pContainer = &parent_res;

    CHECK(pMap(&child_res, out_buf, (DWORD)sizeof(out_buf), NULL) == P3P_SUCCESS_VAL);
    char expected_local[350];
    snprintf(expected_local, sizeof(expected_local), "%s#local", vfs_pol_url);
    CHECK(strcmp(out_buf, expected_local) == 0);

    // 5. GetP3PPolicy (#121) + P3PSignal (hEvent + hwnd PostMessageW) + #123 status + #122 free.
    HWND msg_hwnd = pCreateWindowExW(
        0u, L"STATIC", L"inet132_p3p", 0u, 0, 0, 1, 1, NULL, NULL, NULL, NULL);
    CHECK(msg_hwnd != NULL);
    HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ev != NULL);

    HANDLE h_raw = CreateFileA(
        out_raw_path,
        GENERIC_READ | GENERIC_WRITE,
        FILE_SHARE_READ,
        NULL,
        CREATE_ALWAYS,
        FILE_ATTRIBUTE_NORMAL,
        NULL
    );
    CHECK(h_raw != INVALID_HANDLE_VALUE);

    // Odd-aligned P3PSignal with both hEvent and hwnd notification.
    uint8_t odd_sig_buf[sizeof(P3PSignal) + 2u];
    memset(odd_sig_buf, 0x77, sizeof(odd_sig_buf));
    P3PSignal sig_init;
    memset(&sig_init, 0, sizeof(sig_init));
    sig_init.hwnd = msg_hwnd;
    sig_init.message = WM_P3P_NOTIFY;
    sig_init.hEvent = ev;
    sig_init.pContext = (void *)(uintptr_t)0x1320CAFEu;
    memcpy(odd_sig_buf + 1u, &sig_init, sizeof(P3PSignal));

    CHECK(pGet(
        "http://inet132.invalid/p3p/policies.xml#checkout",
        h_raw,
        NULL,
        (P3PSignal *)(odd_sig_buf + 1u)
    ) == P3P_IN_PROGRESS_VAL);
    CHECK(odd_sig_buf[0] == 0x77 && odd_sig_buf[sizeof(P3PSignal) + 1u] == 0x77);

    P3PSignal sig_out;
    memcpy(&sig_out, odd_sig_buf + 1u, sizeof(P3PSignal));
    CHECK(sig_out.hRequest != NULL);
    CHECK(WaitForSingleObject(ev, 2000u) == WAIT_OBJECT_0);
    CHECK(pStatus(sig_out.hRequest) == P3P_SUCCESS_VAL);

    MSG msg;
    memset(&msg, 0, sizeof(msg));
    CHECK(pPeekMessageW(&msg, msg_hwnd, WM_P3P_NOTIFY, WM_P3P_NOTIFY, 1u /* PM_REMOVE */));
    CHECK(msg.message == WM_P3P_NOTIFY);
    CHECK(msg.wParam == (WPARAM)P3P_SUCCESS_VAL);
    CHECK(msg.lParam == (LPARAM)(uintptr_t)0x1320CAFEu);

    CHECK(pFree(sig_out.hRequest) == P3P_SUCCESS_VAL);
    CHECK(pFree(sig_out.hRequest) == P3P_ERROR_VAL);
    CHECK(pStatus(sig_out.hRequest) == P3P_ERROR_VAL);

    static char read_back[8192];
    size_t read_len = 0;
    CHECK(read_all_file(h_raw, read_back, sizeof(read_back), &read_len));
    CHECK(read_len > 0u);
    CHECK(strstr(read_back, "name=\"checkout\"") != NULL);
    CHECK(strstr(read_back, "Order fulfillment") != NULL);
    CHECK(strstr(read_back, "Standard browsing") == NULL);
    CHECK(CloseHandle(h_raw));

    // 6. GetP3PPolicy with guest-VFS file:// policy + file:// XSL stylesheet transform.
    HANDLE h_xsl = CreateFileA(
        out_xsl_path,
        GENERIC_READ | GENERIC_WRITE,
        FILE_SHARE_READ,
        NULL,
        CREATE_ALWAYS,
        FILE_ATTRIBUTE_NORMAL,
        NULL
    );
    CHECK(h_xsl != INVALID_HANDLE_VALUE);

    WCHAR vfs_xsl_url_w[320];
    for (size_t i = 0; i < sizeof(vfs_xsl_url_w) / sizeof(WCHAR); ++i) {
        vfs_xsl_url_w[i] = (WCHAR)(unsigned char)vfs_xsl_url[i];
        if (vfs_xsl_url[i] == '\0') {
            break;
        }
    }
    CHECK(pGet(expected_local, h_xsl, vfs_xsl_url_w, NULL) == P3P_SUCCESS_VAL);
    CHECK(read_all_file(h_xsl, read_back, sizeof(read_back), &read_len));
    CHECK(strcmp(
        read_back,
        "<p3p><name>local</name><org>VFS Entity</org><access>all</access>"
        "<stmt>Local test|develop</stmt></p3p>"
    ) == 0);

    // Negative GetP3PPolicy cases: missing fragment, malformed XML, bad XSL, read-only handle.
    CHECK(pGet("http://inet132.invalid/p3p/policies.xml#missing", h_xsl, NULL, NULL)
          == P3P_NOT_FOUND_VAL);
    CHECK(pGet(url_bad_xml, h_xsl, NULL, NULL) == P3P_XML_ERROR_VAL);
    CHECK(pGet(url_bad_fmt, h_xsl, NULL, NULL) == P3P_FORMAT_ERR_VAL);
    CHECK(pGet(expected_local, h_xsl, L"<not-xsl/>", NULL) == P3P_FORMAT_ERR_VAL);
    CHECK(pGet(expected_local, h_xsl, L"<xsl:stylesheet><broken>", NULL) == P3P_XML_ERROR_VAL);
    CHECK(CloseHandle(h_xsl));

    HANDLE h_ro = CreateFileA(
        out_ro_path,
        GENERIC_READ,
        FILE_SHARE_READ,
        NULL,
        OPEN_EXISTING,
        FILE_ATTRIBUTE_NORMAL,
        NULL
    );
    CHECK(h_ro != INVALID_HANDLE_VALUE);
    CHECK(pGet(expected_local, h_ro, NULL, NULL) == P3P_FAILED_VAL);
    CHECK(CloseHandle(h_ro));

    // 7. Concurrent multi-threaded P3P handle lifetime & lock-free signaling test.
    HANDLE start_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(start_ev != NULL);
    ThreadJob jobs[4];
    HANDLE threads[4];
    for (int i = 0; i < 4; ++i) {
        jobs[i].fn_map = pMap;
        jobs[i].fn_status = pStatus;
        jobs[i].fn_free = pFree;
        jobs[i].start_ev = start_ev;
        jobs[i].url = (i % 2 == 0)
            ? "http://inet132.invalid/shop/order"
            : "http://inet132.invalid/about";
        jobs[i].verb = (i % 2 == 0) ? "POST" : "GET";
        jobs[i].expected = (i % 2 == 0)
            ? "http://inet132.invalid/p3p/policies.xml#checkout"
            : "http://inet132.invalid/p3p/policies.xml#general";
        jobs[i].ok = 0;
        threads[i] = CreateThread(NULL, 0, p3p_worker, &jobs[i], 0, NULL);
        CHECK(threads[i] != NULL);
    }
    CHECK(SetEvent(start_ev));
    CHECK(WaitForMultipleObjects(4u, threads, TRUE, 5000u) == WAIT_OBJECT_0);
    for (int i = 0; i < 4; ++i) {
        CHECK(CloseHandle(threads[i]));
        CHECK(jobs[i].ok == 1);
    }
    CHECK(CloseHandle(start_ev));

    // 8. Clean up all guest resources.
    CHECK(CloseHandle(ev));
    CHECK(pDestroyWindow(msg_hwnd));
    DeleteFileA(vfs_prf_path);
    DeleteFileA(vfs_pol_path);
    DeleteFileA(vfs_xsl_path);
    DeleteFileA(out_raw_path);
    DeleteFileA(out_xsl_path);
    DeleteFileA(out_ro_path);
    g_DeleteCacheA(url_prf);
    g_DeleteCacheA(url_hdr_prf);
    g_DeleteCacheA(url_pol);
    g_DeleteCacheA(url_bad_xml);
    g_DeleteCacheA(url_bad_fmt);
    g_DeleteCacheA(url_exp_prf);
    g_DeleteCacheA(url_exp_date);
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));
    CHECK(VirtualFree(pair, 0, MEM_RELEASE));
    CHECK(FreeLibrary(user32));
    CHECK(FreeLibrary(wininet));

    puts("PASS zero_inet132");
    return 0;
}
