#undef _WIN32_WINNT
#include "check.h"
#include <wincred.h>
#include <winsafer.h>

#define LOAD(dll, name) __typeof__(&name) p##name = (void *)GetProcAddress(dll, #name); CHECK(p##name)

int main(void) {
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE sec = LoadLibraryW(L"sechost.dll");
    CHECK(adv && sec && is_port_builtin(adv) && is_port_builtin(sec));

    LOAD(sec, CredProtectA);
    LOAD(sec, CredProtectW);
    LOAD(sec, CredUnprotectA);
    LOAD(sec, CredUnprotectW);
    LOAD(sec, CredIsProtectedA);
    LOAD(sec, CredIsProtectedW);

    /* Normal W round-trip, size negotiation, and non-deterministic envelopes */
    WCHAR plain_w[] = L"Guest-Secret-\x2603-01";
    DWORD plain_w_cch = (DWORD)wcslen(plain_w);
    CRED_PROTECTION_TYPE ptype = (CRED_PROTECTION_TYPE)99;
    CHECK(pCredIsProtectedW(plain_w, &ptype) && ptype == CredUnprotected);
    CHECK(GetProcAddress(adv, "CredProtectA"));
    CHECK(GetProcAddress(adv, "CredProtectW"));
    CHECK(GetProcAddress(adv, "CredUnprotectA"));
    CHECK(GetProcAddress(adv, "CredUnprotectW"));
    CHECK(GetProcAddress(adv, "CredIsProtectedA"));
    CHECK(GetProcAddress(adv, "CredIsProtectedW"));

    DWORD enc_cch = 0;
    ptype = (CRED_PROTECTION_TYPE)99;
    CHECK(!pCredProtectW(FALSE, plain_w, plain_w_cch, NULL, &enc_cch, &ptype));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && enc_cch > plain_w_cch && ptype == 99);

    WCHAR enc1[512], enc2[512];
    CHECK(enc_cch < 512);
    memset(enc1, 0x5A, sizeof(enc1));
    DWORD small_cch = enc_cch - 1;
    CHECK(!pCredProtectW(FALSE, plain_w, plain_w_cch, enc1, &small_cch, &ptype));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && small_cch == enc_cch);
    CHECK(enc1[0] == 0x5A5A);

    DWORD cap1 = enc_cch;
    CHECK(pCredProtectW(FALSE, plain_w, plain_w_cch, enc1, &cap1, &ptype));
    CHECK(cap1 == enc_cch && ptype == CredUserProtection && wcslen(enc1) + 1 == cap1);

    DWORD cap2 = enc_cch;
    CHECK(pCredProtectW(FALSE, plain_w, plain_w_cch, enc2, &cap2, NULL));
    CHECK(cap2 == enc_cch && wcscmp(enc1, enc2) != 0);

    ptype = CredUnprotected;
    CHECK(pCredIsProtectedW(enc1, &ptype) && ptype == CredUserProtection);

    /* Unprotect W: size query, exact buffer, both with and without trailing NUL */
    DWORD dec_cch = 0;
    CHECK(!pCredUnprotectW(FALSE, enc1, cap1, NULL, &dec_cch));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && dec_cch == plain_w_cch);

    WCHAR dec_w[64];
    memset(dec_w, 0x33, sizeof(dec_w));
    DWORD too_small = plain_w_cch - 1;
    CHECK(!pCredUnprotectW(FALSE, enc1, cap1, dec_w, &too_small));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && too_small == plain_w_cch);
    CHECK(dec_w[0] == 0x3333);

    CHECK(pCredUnprotectW(FALSE, enc1, cap1, dec_w, &dec_cch));
    CHECK(dec_cch == plain_w_cch && !memcmp(dec_w, plain_w, plain_w_cch * sizeof(WCHAR)));
    CHECK(dec_w[plain_w_cch] == 0x3333);

    dec_cch = 64;
    CHECK(pCredUnprotectW(FALSE, enc2, cap2 - 1, dec_w, &dec_cch));
    CHECK(dec_cch == plain_w_cch && !memcmp(dec_w, plain_w, plain_w_cch * sizeof(WCHAR)));

    /* ANSI uses the guest's UTF-8 ACP. Verify byte counts and contents. */
    char enc_ascii[512];
    for (DWORD i = 0; i < cap1; ++i) enc_ascii[i] = (char)enc1[i];
    DWORD utf8_cch = 0;
    CHECK(!pCredUnprotectA(FALSE, enc_ascii, cap1, NULL, &utf8_cch));
    const char expected_utf8[] = "Guest-Secret-\xe2\x98\x83-01";
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && utf8_cch == sizeof(expected_utf8) - 1);
    char utf8[sizeof(expected_utf8) - 1];
    CHECK(pCredUnprotectA(FALSE, enc_ascii, cap1, utf8, &utf8_cch));
    CHECK(utf8_cch == sizeof(utf8) && !memcmp(utf8, expected_utf8, utf8_cch));

    /* Normal A round-trip and A <-> W cross-interoperability */
    char plain_a[] = "Ascii-Cred-2026";
    DWORD plain_a_cch = (DWORD)strlen(plain_a);
    DWORD enc_a_cch = 0;
    CHECK(!pCredProtectA(FALSE, plain_a, plain_a_cch, NULL, &enc_a_cch, NULL));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER && enc_a_cch < 512);
    char enc_a[512];
    CHECK(pCredProtectA(FALSE, plain_a, plain_a_cch, enc_a, &enc_a_cch, &ptype));
    CHECK(ptype == CredUserProtection && strlen(enc_a) + 1 == enc_a_cch);
    ptype = CredUnprotected;
    CHECK(pCredIsProtectedA(enc_a, &ptype) && ptype == CredUserProtection);

    char dec_a[64];
    DWORD dec_a_cch = sizeof(dec_a);
    CHECK(pCredUnprotectA(FALSE, enc_a, enc_a_cch - 1, dec_a, &dec_a_cch));
    CHECK(dec_a_cch == plain_a_cch && !memcmp(dec_a, plain_a, plain_a_cch));

    WCHAR enc_a_wide[512];
    for (DWORD i = 0; i < enc_a_cch; ++i) enc_a_wide[i] = (WCHAR)(unsigned char)enc_a[i];
    ptype = CredUnprotected;
    CHECK(pCredIsProtectedW(enc_a_wide, &ptype) && ptype == CredUserProtection);
    dec_cch = 64;
    CHECK(pCredUnprotectW(FALSE, enc_a_wide, enc_a_cch, dec_w, &dec_cch));
    CHECK(dec_cch == plain_a_cch && !wcsncmp(dec_w, L"Ascii-Cred-2026", plain_a_cch));

    /* Unaligned guest I/O with guard bytes */
    BYTE unaligned_in[1 + 12];
    unaligned_in[0] = 0xAA;
    memcpy(unaligned_in + 1, L"UnAlgn", 12);
    BYTE unaligned_meta[16];
    memset(unaligned_meta, 0xBB, sizeof(unaligned_meta));
    DWORD zero = 0;
    memcpy(unaligned_meta + 1, &zero, 4);
    CHECK(!pCredProtectW(
        FALSE,
        (LPWSTR)(unaligned_in + 1),
        6,
        NULL,
        (DWORD *)(unaligned_meta + 1),
        (CRED_PROTECTION_TYPE *)(unaligned_meta + 7)));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    DWORD u_need = 0;
    memcpy(&u_need, unaligned_meta + 1, 4);
    CHECK(u_need > 6 && u_need * 2 < 512);

    BYTE unaligned_enc[1 + 512 + 1];
    memset(unaligned_enc, 0xCC, sizeof(unaligned_enc));
    CHECK(pCredProtectW(
        FALSE,
        (LPWSTR)(unaligned_in + 1),
        6,
        (LPWSTR)(unaligned_enc + 1),
        (DWORD *)(unaligned_meta + 1),
        (CRED_PROTECTION_TYPE *)(unaligned_meta + 7)));
    DWORD u_type = 0;
    memcpy(&u_type, unaligned_meta + 7, 4);
    CHECK(u_type == CredUserProtection);
    CHECK(unaligned_enc[0] == 0xCC && unaligned_enc[1 + u_need * 2] == 0xCC);
    CHECK(unaligned_meta[0] == 0xBB && unaligned_meta[5] == 0xBB && unaligned_meta[11] == 0xBB);

    BYTE unaligned_dec[1 + 12 + 1];
    memset(unaligned_dec, 0xDD, sizeof(unaligned_dec));
    DWORD six = 6;
    memcpy(unaligned_meta + 1, &six, 4);
    CHECK(pCredUnprotectW(
        FALSE,
        (LPWSTR)(unaligned_enc + 1),
        u_need,
        (LPWSTR)(unaligned_dec + 1),
        (DWORD *)(unaligned_meta + 1)));
    CHECK(unaligned_dec[0] == 0xDD && unaligned_dec[13] == 0xDD);
    CHECK(!memcmp(unaligned_dec + 1, unaligned_in + 1, 12));

    /* Tampering and unknown format rejection */
    char tampered[512];
    memcpy(tampered, enc_a, enc_a_cch);
    tampered[15] = (tampered[15] == 'A') ? 'B' : 'A';
    dec_a_cch = sizeof(dec_a);
    CHECK(!pCredUnprotectA(FALSE, tampered, enc_a_cch, dec_a, &dec_a_cch));
    CHECK(GetLastError() == ERROR_INVALID_DATA);
    ptype = (CRED_PROTECTION_TYPE)99;
    CHECK(pCredIsProtectedA(tampered, &ptype) && ptype == CredUnprotected);

    dec_a_cch = sizeof(dec_a);
    CHECK(!pCredUnprotectA(FALSE, enc_a, enc_a_cch - 4, dec_a, &dec_a_cch));
    CHECK(GetLastError() == ERROR_INVALID_DATA);

    char unknown[] = "@@BBEQAAAAAAAAAAAAAAAAAAAAAAAA";
    ptype = (CRED_PROTECTION_TYPE)99;
    CHECK(pCredIsProtectedA(unknown, &ptype) && ptype == CredUnprotected);
    dec_a_cch = sizeof(dec_a);
    CHECK(!pCredUnprotectA(FALSE, unknown, (DWORD)strlen(unknown), dec_a, &dec_a_cch));
    CHECK(GetLastError() == ERROR_INVALID_DATA);

    /* Error parameter checks */
    DWORD err_cch = 0;
    CHECK(!pCredProtectA(FALSE, NULL, 4, NULL, &err_cch, NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pCredProtectA(FALSE, plain_a, 0, NULL, &err_cch, NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pCredProtectA(FALSE, plain_a, 4, NULL, NULL, NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    err_cch = 8;
    CHECK(!pCredProtectA(FALSE, plain_a, 4, NULL, &err_cch, NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    err_cch = 0;
    CHECK(!pCredProtectA(FALSE, plain_a, 4, NULL, &err_cch, (CRED_PROTECTION_TYPE *)&err_cch));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pCredIsProtectedA(NULL, &ptype) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pCredIsProtectedA(plain_a, NULL) && GetLastError() == ERROR_INVALID_PARAMETER);

    /* Token restrictions & fAsSelf context binding */
    CHECK(ImpersonateSelf(SecurityImpersonation));
    dec_a_cch = sizeof(dec_a);
    CHECK(pCredUnprotectA(FALSE, enc_a, enc_a_cch, dec_a, &dec_a_cch));
    CHECK(dec_a_cch == plain_a_cch && !memcmp(dec_a, plain_a, plain_a_cch));

    CHECK(ImpersonateSelf(SecurityIdentification));
    dec_a_cch = sizeof(dec_a);
    CHECK(!pCredUnprotectA(FALSE, enc_a, enc_a_cch, dec_a, &dec_a_cch));
    CHECK(GetLastError() == ERROR_BAD_IMPERSONATION_LEVEL);
    dec_a_cch = sizeof(dec_a);
    CHECK(pCredUnprotectA(TRUE, enc_a, enc_a_cch, dec_a, &dec_a_cch));
    CHECK(RevertToSelf());

    CHECK(ImpersonateAnonymousToken(GetCurrentThread()));
    err_cch = 0;
    CHECK(!pCredProtectA(FALSE, plain_a, plain_a_cch, NULL, &err_cch, NULL));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    dec_a_cch = sizeof(dec_a);
    CHECK(!pCredUnprotectA(FALSE, enc_a, enc_a_cch, dec_a, &dec_a_cch));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    dec_a_cch = sizeof(dec_a);
    CHECK(pCredUnprotectA(TRUE, enc_a, enc_a_cch, dec_a, &dec_a_cch));
    CHECK(RevertToSelf());

    /* Restricted token without user SID must fail for fAsSelf=FALSE */
    HANDLE proc_tok = NULL, rest_tok = NULL, imp_tok = NULL;
    CHECK(OpenProcessToken(GetCurrentProcess(), TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_IMPERSONATE, &proc_tok));
    SID_IDENTIFIER_AUTHORITY nt_auth = SECURITY_NT_AUTHORITY;
    PSID restricted_sid = NULL;
    CHECK(AllocateAndInitializeSid(&nt_auth, 1, SECURITY_RESTRICTED_CODE_RID, 0, 0, 0, 0, 0, 0, 0, &restricted_sid));
    SID_AND_ATTRIBUTES restrict_list = { restricted_sid, 0 };
    CHECK(CreateRestrictedToken(proc_tok, 0, 0, NULL, 0, NULL, 1, &restrict_list, &rest_tok));
    FreeSid(restricted_sid);
    CHECK(DuplicateTokenEx(rest_tok, TOKEN_IMPERSONATE | TOKEN_QUERY, NULL, SecurityImpersonation, TokenImpersonation, &imp_tok));
    CHECK(SetThreadToken(NULL, imp_tok));
    err_cch = 0;
    CHECK(!pCredProtectA(FALSE, plain_a, plain_a_cch, NULL, &err_cch, NULL));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    dec_a_cch = sizeof(dec_a);
    CHECK(pCredUnprotectA(TRUE, enc_a, enc_a_cch, dec_a, &dec_a_cch));
    CHECK(RevertToSelf());
    CloseHandle(imp_tok);
    CloseHandle(rest_tok);

    /* Safer constrained token must fail for fAsSelf=FALSE */
    SAFER_LEVEL_HANDLE safer_level = NULL;
    HANDLE safer_tok = NULL, safer_imp = NULL;
    CHECK(SaferCreateLevel(SAFER_SCOPEID_USER, SAFER_LEVELID_CONSTRAINED, SAFER_LEVEL_OPEN, &safer_level, NULL));
    CHECK(SaferComputeTokenFromLevel(safer_level, proc_tok, &safer_tok, 0, NULL));
    CHECK(DuplicateTokenEx(safer_tok, TOKEN_IMPERSONATE | TOKEN_QUERY, NULL, SecurityImpersonation, TokenImpersonation, &safer_imp));
    CHECK(SetThreadToken(NULL, safer_imp));
    dec_a_cch = sizeof(dec_a);
    CHECK(!pCredUnprotectA(FALSE, enc_a, enc_a_cch, dec_a, &dec_a_cch));
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    dec_a_cch = sizeof(dec_a);
    CHECK(pCredUnprotectA(TRUE, enc_a, enc_a_cch, dec_a, &dec_a_cch));
    CHECK(RevertToSelf());
    CloseHandle(safer_imp);
    CloseHandle(safer_tok);
    CHECK(SaferCloseLevel(safer_level));
    CloseHandle(proc_tok);

    puts("PASS zero_credprotect");
    return 0;
}
