// Dynamic Win64 guest test for verified guest-local sechost.dll retail exports:
//   QueryTransientObjectSecurityDescriptor  (retail ord #1215, RVA 0x1f7f0)
//   FreeTransientObjectSecurityDescriptor   (retail ord #1107, RVA 0x1fef0)
//   BuildSecurityDescriptorForSharingAccess (retail ord #1020, RVA 0x26770)
//   BuildSecurityDescriptorForSharingAccessEx (retail ord #1021, RVA 0x26790)
//   LocalGetConditionForString              (retail ord #1144, RVA 0x153d0)
//   LocalGetReferencedTokenTypesForCondition (retail ord #1145, RVA 0x30550)
//   LocalGetStringForCondition              (retail ord #1147, RVA 0x29350)
// Cross-checks Win64 ABI, unaligned guest memory, PAGE_NOACCESS / PAGE_READONLY
// bounds, HKLM TransientObjects REG_BINARY and `%s`-expanded REG_SZ SDDL routes,
// sharing SD DACL + mandatory-label SACL synthesis, and MS-DTYP conditional ACE
// compilation, decompilation, domain SID aliasing, and referenced token masks.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name != NULL)

#define Z_STATUS_SUCCESS              ((LONG)0x00000000L)
#define Z_STATUS_ACCESS_VIOLATION     ((LONG)0xC0000005L)
#define Z_STATUS_INVALID_PARAMETER    ((LONG)0xC000000DL)
#define Z_STATUS_OBJECT_NAME_NOT_FOUND ((LONG)0xC0000034L)
#define Z_STATUS_NOT_SUPPORTED        ((LONG)0xC00000BBL)
#define Z_STATUS_INVALID_TRANSIENT_SD ((LONG)0xC000090BL)

#define Z_ERROR_INVALID_ACE_CONDITION 805u
#define Z_ERROR_INVALID_ACL           1336u

typedef LONG (WINAPI *fn_QueryTransientObjectSecurityDescriptor)(
    ULONG, LPCWSTR, PSECURITY_DESCRIPTOR *);
typedef VOID (WINAPI *fn_FreeTransientObjectSecurityDescriptor)(
    PSECURITY_DESCRIPTOR);
typedef LONG (WINAPI *fn_BuildSecurityDescriptorForSharingAccess)(
    HANDLE, HANDLE, DWORD, PSECURITY_DESCRIPTOR *);
typedef LONG (WINAPI *fn_BuildSecurityDescriptorForSharingAccessEx)(
    HANDLE, HANDLE, DWORD, ULONG, PSECURITY_DESCRIPTOR *);
typedef DWORD (WINAPI *fn_LocalGetConditionForString)(
    LPCWSTR, LPCWSTR *, BYTE **, ULONG *, const void *, const void *, const void *, BYTE, BYTE);
typedef DWORD (WINAPI *fn_LocalGetStringForCondition)(
    const BYTE *, ULONG, LPWSTR *, const void *, const void *, const void *, BYTE);
typedef DWORD (WINAPI *fn_LocalGetReferencedTokenTypesForCondition)(
    const BYTE *, ULONG, ULONG *);

typedef LSTATUS (WINAPI *fn_RegCreateKeyExW)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, const SECURITY_ATTRIBUTES *, PHKEY, LPDWORD);
typedef LSTATUS (WINAPI *fn_RegSetValueExW)(
    HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LSTATUS (WINAPI *fn_RegCloseKey)(HKEY);
typedef LSTATUS (WINAPI *fn_RegDeleteTreeW)(HKEY, LPCWSTR);
typedef BOOL (WINAPI *fn_OpenProcessToken)(HANDLE, DWORD, PHANDLE);
typedef BOOL (WINAPI *fn_DuplicateTokenEx)(
    HANDLE, DWORD, LPSECURITY_ATTRIBUTES, SECURITY_IMPERSONATION_LEVEL, TOKEN_TYPE, PHANDLE);
typedef BOOL (WINAPI *fn_SetTokenInformation)(HANDLE, DWORD, LPVOID, DWORD);
typedef BOOL (WINAPI *fn_IsValidSecurityDescriptor)(PSECURITY_DESCRIPTOR);
typedef DWORD (WINAPI *fn_GetSecurityDescriptorLength)(PSECURITY_DESCRIPTOR);
typedef BOOL (WINAPI *fn_GetSecurityDescriptorDacl)(PSECURITY_DESCRIPTOR, LPBOOL, PACL *, LPBOOL);
typedef BOOL (WINAPI *fn_GetSecurityDescriptorSacl)(PSECURITY_DESCRIPTOR, LPBOOL, PACL *, LPBOOL);
typedef BOOL (WINAPI *fn_GetSecurityDescriptorOwner)(PSECURITY_DESCRIPTOR, PSID *, LPBOOL);
typedef BOOL (WINAPI *fn_GetAce)(PACL, DWORD, LPVOID *);

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    HMODULE sec = LoadLibraryW(L"sechost.dll");
    CHECK(k32 != NULL && adv != NULL && sec != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(adv) && is_port_builtin(sec));

    GET(sec, fn_QueryTransientObjectSecurityDescriptor, QueryTransientObjectSecurityDescriptor);
    GET(sec, fn_FreeTransientObjectSecurityDescriptor, FreeTransientObjectSecurityDescriptor);
    GET(sec, fn_BuildSecurityDescriptorForSharingAccess, BuildSecurityDescriptorForSharingAccess);
    GET(sec, fn_BuildSecurityDescriptorForSharingAccessEx, BuildSecurityDescriptorForSharingAccessEx);
    GET(sec, fn_LocalGetConditionForString, LocalGetConditionForString);
    GET(sec, fn_LocalGetReferencedTokenTypesForCondition, LocalGetReferencedTokenTypesForCondition);
    GET(sec, fn_LocalGetStringForCondition, LocalGetStringForCondition);

    GET(adv, fn_RegCreateKeyExW, RegCreateKeyExW);
    GET(adv, fn_RegSetValueExW, RegSetValueExW);
    GET(adv, fn_RegCloseKey, RegCloseKey);
    GET(adv, fn_RegDeleteTreeW, RegDeleteTreeW);
    GET(adv, fn_OpenProcessToken, OpenProcessToken);
    GET(adv, fn_DuplicateTokenEx, DuplicateTokenEx);
    GET(adv, fn_SetTokenInformation, SetTokenInformation);
    GET(adv, fn_IsValidSecurityDescriptor, IsValidSecurityDescriptor);
    GET(adv, fn_GetSecurityDescriptorLength, GetSecurityDescriptorLength);
    GET(adv, fn_GetSecurityDescriptorDacl, GetSecurityDescriptorDacl);
    GET(adv, fn_GetSecurityDescriptorSacl, GetSecurityDescriptorSacl);
    GET(adv, fn_GetSecurityDescriptorOwner, GetSecurityDescriptorOwner);
    GET(adv, fn_GetAce, GetAce);

    /* Guard pages for memory-access boundary tests. */
    BYTE *noaccess_page = (BYTE *)VirtualAlloc(NULL, 0x4000u, MEM_COMMIT | MEM_RESERVE, PAGE_NOACCESS);
    BYTE *ro_page = (BYTE *)VirtualAlloc(NULL, 0x4000u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(noaccess_page != NULL && ro_page != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 0x4000u, PAGE_READONLY, &old_prot));

    /* ---------------------------------------------------------------------
     * 1. FreeTransientObjectSecurityDescriptor & QueryTransientObjectSecurityDescriptor
     * --------------------------------------------------------------------- */
    pFreeTransientObjectSecurityDescriptor(NULL);

    PSECURITY_DESCRIPTOR sd = NULL;
    CHECK(pQueryTransientObjectSecurityDescriptor(0u, NULL, &sd) == Z_STATUS_INVALID_PARAMETER);
    CHECK(pQueryTransientObjectSecurityDescriptor(0u, L"MissingObj", NULL) == Z_STATUS_INVALID_PARAMETER);
    CHECK(pQueryTransientObjectSecurityDescriptor(7u, L"MissingObj", &sd) == Z_STATUS_INVALID_PARAMETER);
    CHECK(pQueryTransientObjectSecurityDescriptor(13u, L"MissingObj", &sd) == Z_STATUS_INVALID_PARAMETER);
    CHECK(pQueryTransientObjectSecurityDescriptor(0u, (LPCWSTR)(void *)noaccess_page, &sd) == Z_STATUS_ACCESS_VIOLATION);
    CHECK(pQueryTransientObjectSecurityDescriptor(0u, L"MissingObj", (PSECURITY_DESCRIPTOR *)(void *)ro_page) == Z_STATUS_ACCESS_VIOLATION);
    CHECK(pQueryTransientObjectSecurityDescriptor(0u, L"Zero50\\DefinitelyMissing", &sd) == Z_STATUS_OBJECT_NAME_NOT_FOUND);

    const WCHAR *kSubSddl =
        L"Software\\Microsoft\\SecurityManager\\TransientObjects\\%5C%5C.%5CMutex%5CZero50%5CSddlObj";
    const WCHAR *kSubBin =
        L"Software\\Microsoft\\SecurityManager\\TransientObjects\\%5C%5C.%5CEvent%5CZero50Bin";
    const WCHAR *kSubCap =
        L"Software\\Microsoft\\SecurityManager\\TransientObjects\\%5C%5C.%5CNamedPipe%5CZero50Cap";
    const WCHAR *kSubBadCap =
        L"Software\\Microsoft\\SecurityManager\\TransientObjects\\%5C%5C.%5CNamedPipe%5CZero50BadCap";

    HKEY hkey = NULL;
    DWORD disp = 0;
    CHECK(pRegCreateKeyExW(HKEY_LOCAL_MACHINE, kSubSddl, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &hkey, &disp) == ERROR_SUCCESS);
    static const WCHAR kSddlVal[] = L"O:%sD:(A;;GA;;;SY)(A;;GR;;;%s)";
    CHECK(pRegSetValueExW(hkey, L"SecurityDescriptor", 0, REG_SZ, (const BYTE *)kSddlVal, (DWORD)sizeof(kSddlVal)) == ERROR_SUCCESS);
    CHECK(pRegCloseKey(hkey) == ERROR_SUCCESS);

    /* Unaligned ObjectName and unaligned output pointer slot. */
    static const WCHAR kObjSddl[] = L"Zero50\\SddlObj";
    BYTE odd_obj[sizeof(kObjSddl) + 2];
    memset(odd_obj, 0x55, sizeof(odd_obj));
    memcpy(odd_obj + 1, kObjSddl, sizeof(kObjSddl));

    BYTE odd_sd_slot[sizeof(PSECURITY_DESCRIPTOR) + 2];
    memset(odd_sd_slot, 0xAA, sizeof(odd_sd_slot));
    CHECK(pQueryTransientObjectSecurityDescriptor(
        0u,
        (LPCWSTR)(void *)(odd_obj + 1),
        (PSECURITY_DESCRIPTOR *)(void *)(odd_sd_slot + 1)
    ) == Z_STATUS_SUCCESS);
    CHECK(odd_sd_slot[0] == 0xAA && odd_sd_slot[sizeof(odd_sd_slot) - 1] == 0xAA);
    CHECK(odd_obj[0] == 0x55 && odd_obj[sizeof(odd_obj) - 1] == 0x55);

    PSECURITY_DESCRIPTOR sddl_sd = NULL;
    memcpy(&sddl_sd, odd_sd_slot + 1, sizeof(sddl_sd));
    CHECK(sddl_sd != NULL);
    CHECK(pIsValidSecurityDescriptor(sddl_sd));
    DWORD sddl_sd_len = pGetSecurityDescriptorLength(sddl_sd);
    CHECK(sddl_sd_len >= 20u && sddl_sd_len <= 4096u);

    BOOL present = FALSE, defaulted = FALSE;
    PACL dacl = NULL;
    PSID owner = NULL;
    CHECK(pGetSecurityDescriptorDacl(sddl_sd, &present, &dacl, &defaulted) && present && dacl != NULL);
    CHECK(pGetSecurityDescriptorOwner(sddl_sd, &owner, &defaulted) && owner != NULL);

    /* Store binary copy into REG_BINARY transient key and query back via ObjectType=1 (Event). */
    CHECK(pRegCreateKeyExW(HKEY_LOCAL_MACHINE, kSubBin, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &hkey, &disp) == ERROR_SUCCESS);
    CHECK(pRegSetValueExW(hkey, L"SecurityDescriptor", 0, REG_BINARY, (const BYTE *)sddl_sd, sddl_sd_len) == ERROR_SUCCESS);
    CHECK(pRegCloseKey(hkey) == ERROR_SUCCESS);

    PSECURITY_DESCRIPTOR bin_sd = NULL;
    CHECK(pQueryTransientObjectSecurityDescriptor(1u, L"Zero50Bin", &bin_sd) == Z_STATUS_SUCCESS);
    CHECK(bin_sd != NULL && bin_sd != sddl_sd);
    CHECK(pIsValidSecurityDescriptor(bin_sd));
    CHECK(pGetSecurityDescriptorLength(bin_sd) == sddl_sd_len);
    CHECK(memcmp(bin_sd, sddl_sd, sddl_sd_len) == 0);
    pFreeTransientObjectSecurityDescriptor(bin_sd);
    pFreeTransientObjectSecurityDescriptor(sddl_sd);

    /* `{Capability}` license-backed templates honestly fail without faking license policy. */
    CHECK(pRegCreateKeyExW(HKEY_LOCAL_MACHINE, kSubCap, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &hkey, &disp) == ERROR_SUCCESS);
    static const WCHAR kCapVal[] = L"{TestCap}D:(A;;GA;;;SY)";
    CHECK(pRegSetValueExW(hkey, L"SecurityDescriptor", 0, REG_SZ, (const BYTE *)kCapVal, (DWORD)sizeof(kCapVal)) == ERROR_SUCCESS);
    CHECK(pRegCloseKey(hkey) == ERROR_SUCCESS);
    sd = NULL;
    CHECK(pQueryTransientObjectSecurityDescriptor(6u, L"Zero50Cap", &sd) == Z_STATUS_NOT_SUPPORTED);
    CHECK(sd == NULL);

    CHECK(pRegCreateKeyExW(HKEY_LOCAL_MACHINE, kSubBadCap, 0, NULL, 0, KEY_ALL_ACCESS, NULL, &hkey, &disp) == ERROR_SUCCESS);
    static const WCHAR kBadCapVal[] = L"{Unclosed";
    CHECK(pRegSetValueExW(hkey, L"SecurityDescriptor", 0, REG_SZ, (const BYTE *)kBadCapVal, (DWORD)sizeof(kBadCapVal)) == ERROR_SUCCESS);
    CHECK(pRegCloseKey(hkey) == ERROR_SUCCESS);
    CHECK(pQueryTransientObjectSecurityDescriptor(6u, L"Zero50BadCap", &sd) == Z_STATUS_INVALID_TRANSIENT_SD);

    pRegDeleteTreeW(HKEY_LOCAL_MACHINE, kSubSddl);
    pRegDeleteTreeW(HKEY_LOCAL_MACHINE, kSubBin);
    pRegDeleteTreeW(HKEY_LOCAL_MACHINE, kSubCap);
    pRegDeleteTreeW(HKEY_LOCAL_MACHINE, kSubBadCap);

    /* ---------------------------------------------------------------------
     * 2. BuildSecurityDescriptorForSharingAccess & Ex
     * --------------------------------------------------------------------- */
    HANDLE proc_tok = NULL;
    CHECK(pOpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &proc_tok) && proc_tok != NULL);

    SetLastError(0);
    sd = (PSECURITY_DESCRIPTOR)(uintptr_t)0x1234u;
    CHECK(pBuildSecurityDescriptorForSharingAccess(NULL, NULL, GENERIC_READ, &sd) == Z_STATUS_INVALID_PARAMETER);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pBuildSecurityDescriptorForSharingAccess(proc_tok, NULL, 0u, &sd) == Z_STATUS_INVALID_PARAMETER);
    CHECK(pBuildSecurityDescriptorForSharingAccess(proc_tok, NULL, GENERIC_READ, NULL) == Z_STATUS_INVALID_PARAMETER);
    CHECK(pBuildSecurityDescriptorForSharingAccess(proc_tok, NULL, GENERIC_READ, (PSECURITY_DESCRIPTOR *)(void *)ro_page) == Z_STATUS_ACCESS_VIOLATION);
    CHECK(GetLastError() == ERROR_NOACCESS);

    /* Non-Ex with unaligned output slot: builds valid SD with DACL + Owner, no SACL. */
    memset(odd_sd_slot, 0xCC, sizeof(odd_sd_slot));
    CHECK(pBuildSecurityDescriptorForSharingAccess(
        proc_tok,
        NULL,
        GENERIC_READ,
        (PSECURITY_DESCRIPTOR *)(void *)(odd_sd_slot + 1)
    ) == Z_STATUS_SUCCESS);
    CHECK(odd_sd_slot[0] == 0xCC && odd_sd_slot[sizeof(odd_sd_slot) - 1] == 0xCC);
    PSECURITY_DESCRIPTOR share_sd = NULL;
    memcpy(&share_sd, odd_sd_slot + 1, sizeof(share_sd));
    CHECK(share_sd != NULL && pIsValidSecurityDescriptor(share_sd));
    dacl = NULL;
    present = FALSE;
    CHECK(pGetSecurityDescriptorDacl(share_sd, &present, &dacl, &defaulted) && present && dacl != NULL);
    PACL sacl = NULL;
    BOOL sacl_present = FALSE;
    CHECK(pGetSecurityDescriptorSacl(share_sd, &sacl_present, &sacl, &defaulted) && !sacl_present);
    owner = NULL;
    CHECK(pGetSecurityDescriptorOwner(share_sd, &owner, &defaulted) && owner != NULL);
    pFreeTransientObjectSecurityDescriptor(share_sd);

    /* Ex with MandatoryPolicy = 1 (NO_WRITE_UP) and lowered target integrity (Low = 0x1000). */
    HANDLE low_tok = NULL;
    CHECK(pDuplicateTokenEx(proc_tok, TOKEN_ALL_ACCESS, NULL, SecurityImpersonation, TokenPrimary, &low_tok) && low_tok != NULL);
    BYTE low_label_sid[12] = { 1, 1, 0, 0, 0, 0, 0, 16, 0x00, 0x10, 0x00, 0x00 };
    struct {
        PSID sid;
        DWORD attrs;
        DWORD pad;
    } tml;
    _Static_assert(sizeof(tml) == 16, "Win64 TOKEN_MANDATORY_LABEL size");
    tml.sid = low_label_sid;
    tml.attrs = 0x00000020u; /* SE_GROUP_INTEGRITY */
    tml.pad = 0u;
    CHECK(pSetTokenInformation(low_tok, 25u /* TokenIntegrityLevel */, &tml, (DWORD)sizeof(tml)));

    PSECURITY_DESCRIPTOR share_ex_sd = NULL;
    CHECK(pBuildSecurityDescriptorForSharingAccessEx(low_tok, proc_tok, GENERIC_READ, 1u, &share_ex_sd) == Z_STATUS_SUCCESS);
    CHECK(share_ex_sd != NULL && pIsValidSecurityDescriptor(share_ex_sd));
    sacl = NULL;
    sacl_present = FALSE;
    CHECK(pGetSecurityDescriptorSacl(share_ex_sd, &sacl_present, &sacl, &defaulted) && sacl_present && sacl != NULL);
    LPVOID ace_ptr = NULL;
    CHECK(pGetAce(sacl, 0u, &ace_ptr) && ace_ptr != NULL);
    const BYTE *ace = (const BYTE *)ace_ptr;
    CHECK(ace[0] == 0x11u); /* SYSTEM_MANDATORY_LABEL_ACE_TYPE */
    DWORD ace_mask = 0;
    memcpy(&ace_mask, ace + 4, sizeof(ace_mask));
    CHECK(ace_mask == 1u); /* SYSTEM_MANDATORY_LABEL_NO_WRITE_UP */
    CHECK(memcmp(ace + 8, low_label_sid, sizeof(low_label_sid)) == 0); /* min(Medium, Low) == Low */
    pFreeTransientObjectSecurityDescriptor(share_ex_sd);

    /* Invalid MandatoryPolicy bits fail cleanly and zero *SecurityDescriptor. */
    share_ex_sd = (PSECURITY_DESCRIPTOR)(uintptr_t)0x9999u;
    CHECK(pBuildSecurityDescriptorForSharingAccessEx(proc_tok, NULL, GENERIC_READ, 0x80u, &share_ex_sd) == Z_STATUS_INVALID_PARAMETER);
    CHECK(share_ex_sd == NULL);

    CHECK(CloseHandle(low_tok));
    CHECK(CloseHandle(proc_tok));

    /* ---------------------------------------------------------------------
     * 3. LocalGetConditionForString / LocalGetStringForCondition /
     *    LocalGetReferencedTokenTypesForCondition
     * --------------------------------------------------------------------- */
    LPCWSTR end_ptr = NULL;
    BYTE *cond_buf = NULL;
    ULONG cond_len = 0;
    LPWSTR str_out = NULL;
    ULONG ref_types = 0;

    /* Null / zero / guard-page checks. */
    CHECK(pLocalGetConditionForString(NULL, &end_ptr, &cond_buf, &cond_len, NULL, NULL, NULL, 0, 1) == ERROR_INVALID_PARAMETER);
    CHECK(pLocalGetConditionForString(L"(Title==\"VP\")", NULL, &cond_buf, &cond_len, NULL, NULL, NULL, 0, 1) == ERROR_INVALID_PARAMETER);
    CHECK(pLocalGetConditionForString(L"(Title==\"VP\")", &end_ptr, NULL, &cond_len, NULL, NULL, NULL, 0, 1) == ERROR_INVALID_PARAMETER);
    CHECK(pLocalGetConditionForString(L"(Title==\"VP\")", &end_ptr, &cond_buf, NULL, NULL, NULL, NULL, 0, 1) == ERROR_INVALID_PARAMETER);
    CHECK(pLocalGetConditionForString((LPCWSTR)(void *)noaccess_page, &end_ptr, &cond_buf, &cond_len, NULL, NULL, NULL, 0, 1) == ERROR_NOACCESS);
    CHECK(pLocalGetConditionForString(L"(Title==\"VP\")", (LPCWSTR *)(void *)ro_page, &cond_buf, &cond_len, NULL, NULL, NULL, 0, 1) == ERROR_NOACCESS);
    CHECK(pLocalGetStringForCondition(NULL, 6u, &str_out, NULL, NULL, NULL, 0) == ERROR_INVALID_PARAMETER);
    CHECK(pLocalGetStringForCondition((const BYTE *)"artx\0\0", 0u, &str_out, NULL, NULL, NULL, 0) == ERROR_INVALID_PARAMETER);
    CHECK(pLocalGetStringForCondition((const BYTE *)"artx\0\0", 6u, NULL, NULL, NULL, NULL, 0) == ERROR_INVALID_PARAMETER);
    CHECK(pLocalGetStringForCondition(noaccess_page, 8u, &str_out, NULL, NULL, NULL, 0) == ERROR_NOACCESS);
    CHECK(pLocalGetStringForCondition((const BYTE *)"artx\0\0", 6u, (LPWSTR *)(void *)ro_page, NULL, NULL, NULL, 0) == ERROR_NOACCESS);
    CHECK(pLocalGetReferencedTokenTypesForCondition(NULL, 6u, &ref_types) == ERROR_INVALID_PARAMETER);
    CHECK(pLocalGetReferencedTokenTypesForCondition((const BYTE *)"artx\0\0", 0u, &ref_types) == ERROR_INVALID_PARAMETER);
    CHECK(pLocalGetReferencedTokenTypesForCondition(noaccess_page, 8u, &ref_types) == ERROR_NOACCESS);
    CHECK(pLocalGetReferencedTokenTypesForCondition((const BYTE *)"artx\0\0", 6u, (ULONG *)(void *)ro_page) == ERROR_NOACCESS);

    /* MS-DTYP 2.4.4.17.9 example at unaligned address + CompleteString=0 vs 1. */
    static const WCHAR kCondTail[] = L"(Title==\"VP\") tail";
    BYTE odd_cond_in[sizeof(kCondTail) + 2];
    memset(odd_cond_in, 0x33, sizeof(odd_cond_in));
    memcpy(odd_cond_in + 1, kCondTail, sizeof(kCondTail));
    LPCWSTR odd_cond_w = (LPCWSTR)(void *)(odd_cond_in + 1);

    CHECK(pLocalGetConditionForString(odd_cond_w, &end_ptr, &cond_buf, &cond_len, NULL, NULL, NULL, 0, 1) == Z_ERROR_INVALID_ACL);
    CHECK(cond_buf == NULL && cond_len == 0u);

    BYTE odd_end_slot[sizeof(LPCWSTR) + 2];
    BYTE odd_buf_slot[sizeof(BYTE *) + 2];
    BYTE odd_len_slot[sizeof(ULONG) + 2];
    memset(odd_end_slot, 0x77, sizeof(odd_end_slot));
    memset(odd_buf_slot, 0x88, sizeof(odd_buf_slot));
    memset(odd_len_slot, 0x99, sizeof(odd_len_slot));
    CHECK(pLocalGetConditionForString(
        odd_cond_w,
        (LPCWSTR *)(void *)(odd_end_slot + 1),
        (BYTE **)(void *)(odd_buf_slot + 1),
        (ULONG *)(void *)(odd_len_slot + 1),
        NULL, NULL, NULL, 0, 0
    ) == ERROR_SUCCESS);
    CHECK(odd_end_slot[0] == 0x77 && odd_end_slot[sizeof(odd_end_slot) - 1] == 0x77);
    CHECK(odd_buf_slot[0] == 0x88 && odd_buf_slot[sizeof(odd_buf_slot) - 1] == 0x88);
    CHECK(odd_len_slot[0] == 0x99 && odd_len_slot[sizeof(odd_len_slot) - 1] == 0x99);
    memcpy(&end_ptr, odd_end_slot + 1, sizeof(end_ptr));
    memcpy(&cond_buf, odd_buf_slot + 1, sizeof(cond_buf));
    memcpy(&cond_len, odd_len_slot + 1, sizeof(cond_len));

    static const BYTE kExpectedTitleVp[29] = {
        'a','r','t','x',
        0xf8, 0x0a, 0x00, 0x00, 0x00, 'T',0,'i',0,'t',0,'l',0,'e',0,
        0x10, 0x04, 0x00, 0x00, 0x00, 'V',0,'P',0,
        0x80
    };
    CHECK(cond_buf != NULL && cond_len == sizeof(kExpectedTitleVp));
    CHECK(memcmp(cond_buf, kExpectedTitleVp, sizeof(kExpectedTitleVp)) == 0);
    CHECK((const BYTE *)end_ptr == (const BYTE *)odd_cond_w + 13u * 2u);

    /* Unaligned decompile + trailing zero padding accepted. */
    BYTE padded_cond[sizeof(kExpectedTitleVp) + 5];
    memset(padded_cond, 0x00, sizeof(padded_cond));
    memcpy(padded_cond + 1, cond_buf, cond_len);
    str_out = NULL;
    CHECK(pLocalGetStringForCondition(padded_cond + 1, cond_len + 3u, &str_out, NULL, NULL, NULL, 0) == ERROR_SUCCESS);
    CHECK(str_out != NULL && wcscmp(str_out, L"(Title == \"VP\")") == 0);
    CHECK(LocalFree(str_out) == NULL);

    /* Non-zero byte after trailing zero padding is rejected. */
    padded_cond[1 + cond_len + 1] = 0x80u;
    CHECK(pLocalGetStringForCondition(padded_cond + 1, cond_len + 3u, &str_out, NULL, NULL, NULL, 0) == Z_ERROR_INVALID_ACL);

    /* Local attribute sets no token-type bits; existing bits are preserved (OR semantics). */
    ref_types = 0x10u;
    CHECK(pLocalGetReferencedTokenTypesForCondition(cond_buf, cond_len, &ref_types) == ERROR_SUCCESS);
    CHECK(ref_types == 0x10u);
    CHECK(LocalFree(cond_buf) == NULL);

    /* Complex multi-scope expression + %XXXX escaping + Device_Member_of + all 4 token bits. */
    static const WCHAR kComplex[] =
        L"(((@USER.Clear%0020Level >= 0x10) && (Device_Member_of {SID(WD), SID(BA)})) || "
        L"((@RESOURCE.Bin == #0a1b) && (!(@TOKEN.Flag != -42))))";
    cond_buf = NULL;
    cond_len = 0;
    CHECK(pLocalGetConditionForString(kComplex, &end_ptr, &cond_buf, &cond_len, NULL, NULL, NULL, 0, 1) == ERROR_SUCCESS);
    CHECK(cond_buf != NULL && cond_len > 4u && *end_ptr == L'\0');

    BYTE odd_mask_slot[sizeof(ULONG) + 2];
    memset(odd_mask_slot, 0x66, sizeof(odd_mask_slot));
    ULONG zero_mask = 0u;
    memcpy(odd_mask_slot + 1, &zero_mask, sizeof(zero_mask));
    CHECK(pLocalGetReferencedTokenTypesForCondition(cond_buf, cond_len, (ULONG *)(void *)(odd_mask_slot + 1)) == ERROR_SUCCESS);
    CHECK(odd_mask_slot[0] == 0x66 && odd_mask_slot[sizeof(odd_mask_slot) - 1] == 0x66);
    memcpy(&ref_types, odd_mask_slot + 1, sizeof(ref_types));
    CHECK(ref_types == (0x01u | 0x02u | 0x04u | 0x08u));
    /* NULL ReferencedTokenTypes pointer still validates condition cleanly. */
    CHECK(pLocalGetReferencedTokenTypesForCondition(cond_buf, cond_len, NULL) == ERROR_SUCCESS);

    str_out = NULL;
    CHECK(pLocalGetStringForCondition(cond_buf, cond_len, &str_out, NULL, NULL, NULL, 0) == ERROR_SUCCESS);
    CHECK(str_out != NULL && wcscmp(str_out, kComplex) == 0);
    CHECK(LocalFree(str_out) == NULL);
    CHECK(LocalFree(cond_buf) == NULL);

    /* Domain-relative SID alias round-trip (`SID(DA)` with caller-supplied DomainSid). */
    static const BYTE kDomainSid[24] = {
        1, 4, 0, 0, 0, 0, 0, 5,
        21, 0, 0, 0,  1, 0, 0, 0,  2, 0, 0, 0,  3, 0, 0, 0
    };
    cond_buf = NULL;
    cond_len = 0;
    CHECK(pLocalGetConditionForString(L"(Member_of SID(DA))", &end_ptr, &cond_buf, &cond_len, NULL, kDomainSid, NULL, 0, 1) == ERROR_SUCCESS);
    str_out = NULL;
    CHECK(pLocalGetStringForCondition(cond_buf, cond_len, &str_out, NULL, kDomainSid, NULL, 0) == ERROR_SUCCESS);
    CHECK(str_out != NULL && wcscmp(str_out, L"(Member_of SID(DA))") == 0);
    CHECK(LocalFree(str_out) == NULL);
    CHECK(LocalFree(cond_buf) == NULL);

    /* Exists/@RESOURCE allowed (bit 0x02); Exists/@USER rejected; bad magic -> 805. */
    cond_buf = NULL;
    cond_len = 0;
    CHECK(pLocalGetConditionForString(L"(Exists @RESOURCE.Tag)", &end_ptr, &cond_buf, &cond_len, NULL, NULL, NULL, 0, 1) == ERROR_SUCCESS);
    ref_types = 0u;
    CHECK(pLocalGetReferencedTokenTypesForCondition(cond_buf, cond_len, &ref_types) == ERROR_SUCCESS);
    CHECK(ref_types == 0x02u);
    CHECK(LocalFree(cond_buf) == NULL);

    CHECK(pLocalGetConditionForString(L"(Exists @USER.Foo)", &end_ptr, &cond_buf, &cond_len, NULL, NULL, NULL, 0, 1) == Z_ERROR_INVALID_ACL);
    static const BYTE kBadMagic[6] = { 'n', 'o', 'p', 'e', 0, 0 };
    CHECK(pLocalGetStringForCondition(kBadMagic, sizeof(kBadMagic), &str_out, NULL, NULL, NULL, 0) == Z_ERROR_INVALID_ACE_CONDITION);
    CHECK(pLocalGetReferencedTokenTypesForCondition(kBadMagic, sizeof(kBadMagic), &ref_types) == Z_ERROR_INVALID_ACE_CONDITION);

    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));
    CHECK(VirtualFree(noaccess_page, 0, MEM_RELEASE));
    CHECK(FreeLibrary(sec));
    CHECK(FreeLibrary(adv));
    puts("PASS zero_sechost_50");
    return 0;
}
