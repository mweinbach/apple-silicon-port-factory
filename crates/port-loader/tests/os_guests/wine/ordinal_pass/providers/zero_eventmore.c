// Dynamic Win64 guest verification for advapi32.dll GetSiteSidFromToken
// interoperating with OpenProcessToken, CreateRestrictedToken, DuplicateTokenEx,
// SetThreadToken, RevertToSelf, ImpersonateAnonymousToken, ConvertStringSidToSidW,
// IsValidSid, EqualSid, GetLengthSid, LocalFree, HeapFree, and RtlFreeHeap.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>

#ifndef ERROR_CANT_OPEN_ANONYMOUS
#define ERROR_CANT_OPEN_ANONYMOUS 1347UL
#endif

typedef PSID (WINAPI *get_site_sid_from_token_fn)(HANDLE);
typedef BOOL (WINAPI *open_process_token_fn)(HANDLE, DWORD, PHANDLE);
typedef BOOL (WINAPI *create_restricted_token_fn)(
    HANDLE, DWORD, DWORD, PSID_AND_ATTRIBUTES, DWORD, PLUID_AND_ATTRIBUTES,
    DWORD, PSID_AND_ATTRIBUTES, PHANDLE);
typedef BOOL (WINAPI *duplicate_token_ex_fn)(
    HANDLE, DWORD, LPSECURITY_ATTRIBUTES, SECURITY_IMPERSONATION_LEVEL,
    TOKEN_TYPE, PHANDLE);
typedef BOOL (WINAPI *set_thread_token_fn)(PHANDLE, HANDLE);
typedef BOOL (WINAPI *revert_to_self_fn)(void);
typedef BOOL (WINAPI *impersonate_anonymous_token_fn)(HANDLE);
typedef BOOL (WINAPI *convert_string_sid_to_sid_w_fn)(LPCWSTR, PSID *);
typedef BOOL (WINAPI *is_valid_sid_fn)(PSID);
typedef BOOL (WINAPI *equal_sid_fn)(PSID, PSID);
typedef DWORD (WINAPI *get_length_sid_fn)(PSID);
typedef BOOLEAN (WINAPI *rtl_free_heap_fn)(PVOID, ULONG, PVOID);

_Static_assert(sizeof(SID_AND_ATTRIBUTES) == 16, "SID_AND_ATTRIBUTES Win64 size");
_Static_assert(offsetof(SID_AND_ATTRIBUTES, Attributes) == 8, "SID_AND_ATTRIBUTES Attributes offset");

int main(void) {
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE ntdll = LoadLibraryW(L"ntdll.dll");
    CHECK(adv && ntdll && is_port_builtin(adv) && is_port_builtin(ntdll));

    get_site_sid_from_token_fn pGetSiteSid =
        (get_site_sid_from_token_fn)GetProcAddress(adv, "GetSiteSidFromToken");
    open_process_token_fn pOpenProcessToken =
        (open_process_token_fn)GetProcAddress(adv, "OpenProcessToken");
    create_restricted_token_fn pCreateRestrictedToken =
        (create_restricted_token_fn)GetProcAddress(adv, "CreateRestrictedToken");
    duplicate_token_ex_fn pDuplicateTokenEx =
        (duplicate_token_ex_fn)GetProcAddress(adv, "DuplicateTokenEx");
    set_thread_token_fn pSetThreadToken =
        (set_thread_token_fn)GetProcAddress(adv, "SetThreadToken");
    revert_to_self_fn pRevertToSelf =
        (revert_to_self_fn)GetProcAddress(adv, "RevertToSelf");
    impersonate_anonymous_token_fn pImpersonateAnonymous =
        (impersonate_anonymous_token_fn)GetProcAddress(adv, "ImpersonateAnonymousToken");
    convert_string_sid_to_sid_w_fn pStrToSidW =
        (convert_string_sid_to_sid_w_fn)GetProcAddress(adv, "ConvertStringSidToSidW");
    is_valid_sid_fn pIsValidSid =
        (is_valid_sid_fn)GetProcAddress(adv, "IsValidSid");
    equal_sid_fn pEqualSid =
        (equal_sid_fn)GetProcAddress(adv, "EqualSid");
    get_length_sid_fn pGetLengthSid =
        (get_length_sid_fn)GetProcAddress(adv, "GetLengthSid");
    rtl_free_heap_fn pRtlFreeHeap =
        (rtl_free_heap_fn)GetProcAddress(ntdll, "RtlFreeHeap");
    CHECK(pGetSiteSid && pOpenProcessToken && pCreateRestrictedToken && pDuplicateTokenEx &&
          pSetThreadToken && pRevertToSelf && pImpersonateAnonymous && pStrToSidW &&
          pIsValidSid && pEqualSid && pGetLengthSid && pRtlFreeHeap);

    HANDLE proc_tok = NULL;
    CHECK(pOpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_DUPLICATE, &proc_tok));

    // 1. Unrestricted process token returns NULL without overwriting LastError.
    SetLastError(0x1357UL);
    CHECK(pGetSiteSid(proc_tok) == NULL);
    CHECK(GetLastError() == 0x1357UL);

    PSID non_site = NULL, site_a = NULL, site_b = NULL;
    CHECK(pStrToSidW(L"S-1-5-12", &non_site));
    CHECK(pStrToSidW(L"S-1-7-10-20", &site_a));
    CHECK(pStrToSidW(L"S-1-7-30-40", &site_b));
    CHECK(pGetLengthSid(site_a) == 16 && pGetLengthSid(site_b) == 16);

    // 2. Restricted token with only a non-site SID returns NULL cleanly.
    SID_AND_ATTRIBUTES only_non_site;
    memset(&only_non_site, 0, sizeof(only_non_site));
    only_non_site.Sid = non_site;
    HANDLE non_site_tok = NULL;
    CHECK(pCreateRestrictedToken(
        proc_tok, 0, 0, NULL, 0, NULL, 1, &only_non_site, &non_site_tok));
    SetLastError(0x2468UL);
    CHECK(pGetSiteSid(non_site_tok) == NULL);
    CHECK(GetLastError() == 0x2468UL);

    // 3. Restricted token with [non_site, site_a, site_b] (passed unaligned) returns site_a.
    SID_AND_ATTRIBUTES mixed[3];
    memset(mixed, 0, sizeof(mixed));
    mixed[0].Sid = non_site;
    mixed[1].Sid = site_a;
    mixed[2].Sid = site_b;
    unsigned char raw[1 + sizeof(mixed)];
    raw[0] = 0xAA;
    memcpy(raw + 1, mixed, sizeof(mixed));
    HANDLE restricted = NULL;
    CHECK(pCreateRestrictedToken(
        proc_tok, 0, 0, NULL, 0, NULL, 3, (PSID_AND_ATTRIBUTES)(raw + 1), &restricted));

    PSID got_local = pGetSiteSid(restricted);
    CHECK(got_local != NULL);
    CHECK(pIsValidSid(got_local));
    CHECK(pGetLengthSid(got_local) == 16);
    CHECK(pEqualSid(got_local, site_a));
    CHECK(!pEqualSid(got_local, site_b));
    CHECK(LocalFree(got_local) == NULL);

    PSID got_heap = pGetSiteSid(restricted);
    CHECK(got_heap != NULL && pEqualSid(got_heap, site_a));
    CHECK(HeapFree(GetProcessHeap(), 0, got_heap));

    PSID got_rtl = pGetSiteSid(restricted);
    CHECK(got_rtl != NULL && pEqualSid(got_rtl, site_a));
    CHECK(pRtlFreeHeap(GetProcessHeap(), 0, got_rtl) != 0);

    // 4. Impersonation + pseudo-token handles (-4 process, -5 thread, -6 effective).
    const HANDLE kProcPseudo = (HANDLE)(INT_PTR)-4;
    const HANDLE kThreadPseudo = (HANDLE)(INT_PTR)-5;
    const HANDLE kEffectivePseudo = (HANDLE)(INT_PTR)-6;

    SetLastError(0);
    CHECK(pGetSiteSid(kThreadPseudo) == NULL && GetLastError() == ERROR_NO_TOKEN);
    SetLastError(0x3579UL);
    CHECK(pGetSiteSid(kProcPseudo) == NULL && GetLastError() == 0x3579UL);
    CHECK(pGetSiteSid(kEffectivePseudo) == NULL && GetLastError() == 0x3579UL);

    HANDLE imp_tok = NULL;
    CHECK(pDuplicateTokenEx(
        restricted,
        TOKEN_QUERY | TOKEN_IMPERSONATE,
        NULL,
        SecurityImpersonation,
        TokenImpersonation,
        &imp_tok));
    CHECK(pSetThreadToken(NULL, imp_tok));

    PSID got_thread = pGetSiteSid(kThreadPseudo);
    CHECK(got_thread != NULL && pEqualSid(got_thread, site_a));
    CHECK(LocalFree(got_thread) == NULL);

    PSID got_eff = pGetSiteSid(kEffectivePseudo);
    CHECK(got_eff != NULL && pEqualSid(got_eff, site_a));
    CHECK(LocalFree(got_eff) == NULL);

    CHECK(pGetSiteSid(kProcPseudo) == NULL);

    // Anonymous impersonation -> ERROR_CANT_OPEN_ANONYMOUS on -5 and -6.
    CHECK(pImpersonateAnonymous(GetCurrentThread()));
    SetLastError(0);
    CHECK(pGetSiteSid(kThreadPseudo) == NULL && GetLastError() == ERROR_CANT_OPEN_ANONYMOUS);
    SetLastError(0);
    CHECK(pGetSiteSid(kEffectivePseudo) == NULL && GetLastError() == ERROR_CANT_OPEN_ANONYMOUS);
    CHECK(pRevertToSelf());

    // 5. Negative handles: NULL, INVALID_HANDLE_VALUE, non-token, access denied, closed.
    SetLastError(0);
    CHECK(pGetSiteSid(NULL) == NULL && GetLastError() == ERROR_INVALID_HANDLE);
    SetLastError(0);
    CHECK(pGetSiteSid(INVALID_HANDLE_VALUE) == NULL && GetLastError() == ERROR_INVALID_HANDLE);

    HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ev != NULL);
    SetLastError(0);
    CHECK(pGetSiteSid(ev) == NULL && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(CloseHandle(ev));

    HANDLE no_query = NULL;
    CHECK(pOpenProcessToken(GetCurrentProcess(), TOKEN_DUPLICATE, &no_query));
    SetLastError(0);
    CHECK(pGetSiteSid(no_query) == NULL && GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(CloseHandle(no_query));

    SetLastError(0);
    CHECK(pGetSiteSid(no_query) == NULL && GetLastError() == ERROR_INVALID_HANDLE);

    CHECK(CloseHandle(imp_tok));
    CHECK(CloseHandle(restricted));
    CHECK(CloseHandle(non_site_tok));
    CHECK(CloseHandle(proc_tok));
    CHECK(LocalFree(site_b) == NULL);
    CHECK(LocalFree(site_a) == NULL);
    CHECK(LocalFree(non_site) == NULL);

    puts("PASS zero_eventmore");
    return 0;
}
