// Dynamic Win64 guest test for retail-verified mscms.dll!WcsGpCanInstallOrUninstallProfiles
// implemented in mscms/auth175.rs (Win10 17763/19041 & Win11 26100 x64 ord #99).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#define GET(lib, type, name)                                     \
    type p##name = (type)(void *)GetProcAddress((lib), #name);   \
    CHECK(p##name != NULL)

#define HR_OK_            ((HRESULT)0x00000000L)
#define HR_FAIL_          ((HRESULT)0x80004005L)
#define HR_ACCESSDENIED_  ((HRESULT)0x80070005L)
#define HR_INVALIDARG_    ((HRESULT)0x80070057L)
#define HR_MORE_DATA_     ((HRESULT)0x800700EAL)

#define KEY_ALL_ACCESS_   0x000F003Fu
#define DACL_INFO_        0x00000004u
#define SDDL_REV_1_       1u
#define REG_SZ_           1u
#define REG_BINARY_       3u
#define REG_DWORD_        4u
#define REG_QWORD_        11u
#define TOKEN_DUP_        0x0002u
#define SEC_ANON_         0u
#define SEC_IMP_          2u
#define WRITE_RESTRICTED_ 0x00000008u

static const WCHAR kPolicySubkey[] =
    L"Software\\Policies\\Microsoft\\Windows\\WindowsColorSystem";
static const WCHAR kPolicyValue[] = L"ProhibitInstallUninstall";

// S-1-5-32-545 (BUILTIN\Users) and S-1-5-32-546 (BUILTIN\Guests)
static const BYTE kSidBuiltinUsers[16] = {
    1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x21, 0x02, 0, 0
};
static const BYTE kSidBuiltinGuests[16] = {
    1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x22, 0x02, 0, 0
};

typedef struct {
    const void *Sid;
    DWORD Attributes;
    DWORD Pad;
} LOCAL_SID_AND_ATTRIBUTES;

_Static_assert(sizeof(LOCAL_SID_AND_ATTRIBUTES) == 16, "SID_AND_ATTRIBUTES size");

typedef HRESULT (WINAPI *PFN_WcsGpCanInstallOrUninstallProfiles)(BOOL *);

typedef LONG (WINAPI *PFN_RegCreateKeyExW)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, DWORD, void *, HKEY *, DWORD *);
typedef LONG (WINAPI *PFN_RegSetValueExW)(
    HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *PFN_RegDeleteValueW)(HKEY, LPCWSTR);
typedef LONG (WINAPI *PFN_RegDeleteKeyW)(HKEY, LPCWSTR);
typedef LONG (WINAPI *PFN_RegCloseKey)(HKEY);
typedef LONG (WINAPI *PFN_RegSetKeySecurity)(HKEY, DWORD, const void *);
typedef BOOL (WINAPI *PFN_ConvertStringSecurityDescriptorToSecurityDescriptorW)(
    LPCWSTR, DWORD, void **, DWORD *);
typedef BOOL (WINAPI *PFN_OpenProcessToken)(HANDLE, DWORD, HANDLE *);
typedef BOOL (WINAPI *PFN_CreateRestrictedToken)(
    HANDLE, DWORD, DWORD, const void *, DWORD, const void *, DWORD, const void *, HANDLE *);
typedef BOOL (WINAPI *PFN_DuplicateToken)(HANDLE, DWORD, HANDLE *);
typedef BOOL (WINAPI *PFN_SetThreadToken)(const HANDLE *, HANDLE);
typedef BOOL (WINAPI *PFN_ImpersonateAnonymousToken)(HANDLE);
typedef BOOL (WINAPI *PFN_RevertToSelf)(void);

typedef HANDLE (WINAPI *PFN_EnterCriticalPolicySection)(BOOL);
typedef BOOL   (WINAPI *PFN_LeaveCriticalPolicySection)(HANDLE);
typedef BOOL   (WINAPI *PFN_RegisterGPNotification)(HANDLE, BOOL);
typedef BOOL   (WINAPI *PFN_UnregisterGPNotification)(HANDLE);

static PFN_RegCreateKeyExW pRegCreateKeyExW;
static PFN_RegSetValueExW pRegSetValueExW;
static PFN_RegDeleteValueW pRegDeleteValueW;
static PFN_RegDeleteKeyW pRegDeleteKeyW;
static PFN_RegCloseKey pRegCloseKey;
static PFN_RegSetKeySecurity pRegSetKeySecurity;
static PFN_ConvertStringSecurityDescriptorToSecurityDescriptorW pConvertSddlW;
static PFN_OpenProcessToken pOpenProcessToken;
static PFN_CreateRestrictedToken pCreateRestrictedToken;
static PFN_DuplicateToken pDuplicateToken;
static PFN_SetThreadToken pSetThreadToken;
static PFN_ImpersonateAnonymousToken pImpersonateAnonymousToken;
static PFN_RevertToSelf pRevertToSelf;

static uint32_t rd_u32_unaligned(const BYTE *p) {
    uint32_t v = 0u;
    memcpy(&v, p, sizeof(v));
    return v;
}

static void wr_u32_unaligned(BYTE *p, uint32_t v) {
    memcpy(p, &v, sizeof(v));
}

static void cleanup_policy_keys(void) {
    if (pRevertToSelf) {
        pRevertToSelf();
    }
    if (pRegDeleteKeyW) {
        pRegDeleteKeyW(HKEY_LOCAL_MACHINE, kPolicySubkey);
        pRegDeleteKeyW(HKEY_CURRENT_USER, kPolicySubkey);
    }
}

static int set_policy_raw(HKEY root, DWORD ty, const void *data, DWORD cb) {
    HKEY hkey = NULL;
    if (pRegCreateKeyExW(
            root, kPolicySubkey, 0u, NULL, 0u, KEY_ALL_ACCESS_, NULL, &hkey, NULL) != 0L) {
        return 0;
    }
    LONG rc = pRegSetValueExW(hkey, kPolicyValue, 0u, ty, (const BYTE *)data, cb);
    LONG crc = pRegCloseKey(hkey);
    return rc == 0L && crc == 0L;
}

static int set_policy_dword(HKEY root, DWORD val) {
    return set_policy_raw(root, REG_DWORD_, &val, (DWORD)sizeof(val));
}

static int set_policy_sddl(HKEY root, LPCWSTR sddl) {
    HKEY hkey = NULL;
    if (pRegCreateKeyExW(
            root, kPolicySubkey, 0u, NULL, 0u, KEY_ALL_ACCESS_, NULL, &hkey, NULL) != 0L) {
        return 0;
    }
    void *sd = NULL;
    if (!pConvertSddlW(sddl, SDDL_REV_1_, &sd, NULL) || !sd) {
        pRegCloseKey(hkey);
        return 0;
    }
    LONG rc = pRegSetKeySecurity(hkey, DACL_INFO_, sd);
    HLOCAL freed = LocalFree(sd);
    LONG crc = pRegCloseKey(hkey);
    return rc == 0L && freed == NULL && crc == 0L;
}

int main(void) {
    HMODULE mscms = LoadLibraryA("mscms.dll");
    CHECK(mscms != NULL);
    HMODULE advapi = LoadLibraryA("advapi32.dll");
    CHECK(advapi != NULL);
    HMODULE userenv = LoadLibraryA("userenv.dll");
    CHECK(userenv != NULL);

    GET(mscms, PFN_WcsGpCanInstallOrUninstallProfiles, WcsGpCanInstallOrUninstallProfiles);

    pRegCreateKeyExW = (PFN_RegCreateKeyExW)(void *)GetProcAddress(advapi, "RegCreateKeyExW");
    pRegSetValueExW = (PFN_RegSetValueExW)(void *)GetProcAddress(advapi, "RegSetValueExW");
    pRegDeleteValueW = (PFN_RegDeleteValueW)(void *)GetProcAddress(advapi, "RegDeleteValueW");
    pRegDeleteKeyW = (PFN_RegDeleteKeyW)(void *)GetProcAddress(advapi, "RegDeleteKeyW");
    pRegCloseKey = (PFN_RegCloseKey)(void *)GetProcAddress(advapi, "RegCloseKey");
    pRegSetKeySecurity = (PFN_RegSetKeySecurity)(void *)GetProcAddress(advapi, "RegSetKeySecurity");
    pConvertSddlW = (PFN_ConvertStringSecurityDescriptorToSecurityDescriptorW)(void *)
        GetProcAddress(advapi, "ConvertStringSecurityDescriptorToSecurityDescriptorW");
    pOpenProcessToken = (PFN_OpenProcessToken)(void *)GetProcAddress(advapi, "OpenProcessToken");
    pCreateRestrictedToken =
        (PFN_CreateRestrictedToken)(void *)GetProcAddress(advapi, "CreateRestrictedToken");
    pDuplicateToken = (PFN_DuplicateToken)(void *)GetProcAddress(advapi, "DuplicateToken");
    pSetThreadToken = (PFN_SetThreadToken)(void *)GetProcAddress(advapi, "SetThreadToken");
    pImpersonateAnonymousToken =
        (PFN_ImpersonateAnonymousToken)(void *)GetProcAddress(advapi, "ImpersonateAnonymousToken");
    pRevertToSelf = (PFN_RevertToSelf)(void *)GetProcAddress(advapi, "RevertToSelf");
    CHECK(pRegCreateKeyExW && pRegSetValueExW && pRegDeleteValueW && pRegDeleteKeyW && pRegCloseKey);
    CHECK(pRegSetKeySecurity && pConvertSddlW && pOpenProcessToken && pCreateRestrictedToken);
    CHECK(pDuplicateToken && pSetThreadToken && pImpersonateAnonymousToken && pRevertToSelf);

    GET(userenv, PFN_EnterCriticalPolicySection, EnterCriticalPolicySection);
    GET(userenv, PFN_LeaveCriticalPolicySection, LeaveCriticalPolicySection);
    GET(userenv, PFN_RegisterGPNotification, RegisterGPNotification);
    GET(userenv, PFN_UnregisterGPNotification, UnregisterGPNotification);

    cleanup_policy_keys();

    // 1. Positive: default unconfigured state returns S_OK + TRUE on aligned and
    //    odd-aligned (+1) output slots, preserving LastError.
    SetLastError(0x13572468u);
    BOOL allowed = 77;
    CHECK(pWcsGpCanInstallOrUninstallProfiles(&allowed) == HR_OK_);
    CHECK(allowed == TRUE);
    CHECK(GetLastError() == 0x13572468u);

    BYTE unaligned[6] = { 0xA5u, 0xCCu, 0xCCu, 0xCCu, 0xCCu, 0x5Au };
    CHECK(pWcsGpCanInstallOrUninstallProfiles((BOOL *)(void *)(unaligned + 1)) == HR_OK_);
    CHECK(rd_u32_unaligned(unaligned + 1) == 1u);
    CHECK(unaligned[0] == 0xA5u && unaligned[5] == 0x5Au);
    CHECK(GetLastError() == 0x13572468u);

    // 2. Positive: HKCU values (non-zero -> FALSE, zero -> TRUE) and HKLM precedence
    //    (including HKLM=0 explicitly overriding HKCU=1, and empty HKLM falling through).
    CHECK(set_policy_dword(HKEY_CURRENT_USER, 1u));
    CHECK(pWcsGpCanInstallOrUninstallProfiles(&allowed) == HR_OK_ && allowed == FALSE);

    CHECK(set_policy_dword(HKEY_CURRENT_USER, 0xCAFEBABEu));
    CHECK(pWcsGpCanInstallOrUninstallProfiles(&allowed) == HR_OK_ && allowed == FALSE);

    CHECK(set_policy_dword(HKEY_CURRENT_USER, 0u));
    CHECK(pWcsGpCanInstallOrUninstallProfiles(&allowed) == HR_OK_ && allowed == TRUE);

    CHECK(set_policy_dword(HKEY_CURRENT_USER, 1u));
    CHECK(set_policy_dword(HKEY_LOCAL_MACHINE, 0u));
    CHECK(pWcsGpCanInstallOrUninstallProfiles(&allowed) == HR_OK_ && allowed == TRUE);

    CHECK(set_policy_dword(HKEY_CURRENT_USER, 0u));
    CHECK(set_policy_dword(HKEY_LOCAL_MACHINE, 1u));
    CHECK(pWcsGpCanInstallOrUninstallProfiles(&allowed) == HR_OK_ && allowed == FALSE);

    HKEY hklm_key = NULL;
    CHECK(pRegCreateKeyExW(
              HKEY_LOCAL_MACHINE, kPolicySubkey, 0u, NULL, 0u, KEY_ALL_ACCESS_, NULL, &hklm_key, NULL) == 0L);
    CHECK(pRegDeleteValueW(hklm_key, kPolicyValue) == 0L);
    CHECK(pRegCloseKey(hklm_key) == 0L);
    CHECK(set_policy_dword(HKEY_CURRENT_USER, 1u));
    CHECK(pWcsGpCanInstallOrUninstallProfiles(&allowed) == HR_OK_ && allowed == FALSE);

    // 3. Negative: malformed registry value types/sizes fail without modifying output
    //    and without falling through from HKLM to HKCU.
    CHECK(set_policy_dword(HKEY_CURRENT_USER, 0u));
    BOOL sentinel = (BOOL)0x55AA55AAu;

    const WCHAR short_sz[] = L"1";
    CHECK(set_policy_raw(HKEY_LOCAL_MACHINE, REG_SZ_, short_sz, (DWORD)sizeof(short_sz)));
    CHECK(pWcsGpCanInstallOrUninstallProfiles(&sentinel) == HR_FAIL_);
    CHECK(sentinel == (BOOL)0x55AA55AAu);

    const BYTE bin4[4] = { 1u, 0u, 0u, 0u };
    CHECK(set_policy_raw(HKEY_LOCAL_MACHINE, REG_BINARY_, bin4, 4u));
    CHECK(pWcsGpCanInstallOrUninstallProfiles(&sentinel) == HR_FAIL_);
    CHECK(sentinel == (BOOL)0x55AA55AAu);

    const BYTE short_dw[2] = { 1u, 0u };
    CHECK(set_policy_raw(HKEY_LOCAL_MACHINE, REG_DWORD_, short_dw, 2u));
    CHECK(pWcsGpCanInstallOrUninstallProfiles(&sentinel) == HR_FAIL_);
    CHECK(sentinel == (BOOL)0x55AA55AAu);

    const uint64_t qword_val = 1ull;
    CHECK(set_policy_raw(HKEY_LOCAL_MACHINE, REG_QWORD_, &qword_val, (DWORD)sizeof(qword_val)));
    CHECK(pWcsGpCanInstallOrUninstallProfiles(&sentinel) == HR_MORE_DATA_);
    CHECK(sentinel == (BOOL)0x55AA55AAu);

    const WCHAR long_sz[] = L"prohibit";
    CHECK(set_policy_raw(HKEY_LOCAL_MACHINE, REG_SZ_, long_sz, (DWORD)sizeof(long_sz)));
    CHECK(pWcsGpCanInstallOrUninstallProfiles(&sentinel) == HR_MORE_DATA_);
    CHECK(sentinel == (BOOL)0x55AA55AAu);

    // 4. Positive & Negative: guest registry DACLs and effective caller tokens.
    cleanup_policy_keys();
    CHECK(set_policy_dword(HKEY_LOCAL_MACHINE, 1u));
    CHECK(set_policy_dword(HKEY_CURRENT_USER, 0u));
    CHECK(set_policy_sddl(HKEY_LOCAL_MACHINE, L"D:(A;;KR;;;BU)"));
    allowed = 99;
    CHECK(pWcsGpCanInstallOrUninstallProfiles(&allowed) == HR_OK_ && allowed == FALSE);

    HANDLE proc_tok = NULL;
    CHECK(pOpenProcessToken(GetCurrentProcess(), TOKEN_DUP_, &proc_tok) && proc_tok != NULL);

    // Disabling BUILTIN\Users turns BU deny-only, denying KEY_READ against D:(A;;KR;;;BU).
    LOCAL_SID_AND_ATTRIBUTES disable_bu = { kSidBuiltinUsers, 0u, 0u };
    HANDLE no_bu_tok = NULL;
    HANDLE no_bu_imp = NULL;
    CHECK(pCreateRestrictedToken(proc_tok, 0u, 1u, &disable_bu, 0u, NULL, 0u, NULL, &no_bu_tok));
    CHECK(pDuplicateToken(no_bu_tok, SEC_IMP_, &no_bu_imp));
    CHECK(pSetThreadToken(NULL, no_bu_imp));
    sentinel = (BOOL)0x12345678u;
    CHECK(pWcsGpCanInstallOrUninstallProfiles(&sentinel) == HR_ACCESSDENIED_);
    CHECK(sentinel == (BOOL)0x12345678u);
    CHECK(pRevertToSelf());
    CHECK(CloseHandle(no_bu_imp));
    CHECK(CloseHandle(no_bu_tok));

    // Restricting SID not in DACL denies KEY_READ unless WRITE_RESTRICTED is set.
    LOCAL_SID_AND_ATTRIBUTES restrict_guests = { kSidBuiltinGuests, 0u, 0u };
    HANDLE rest_tok = NULL;
    HANDLE rest_imp = NULL;
    CHECK(pCreateRestrictedToken(proc_tok, 0u, 0u, NULL, 0u, NULL, 1u, &restrict_guests, &rest_tok));
    CHECK(pDuplicateToken(rest_tok, SEC_IMP_, &rest_imp));
    CHECK(pSetThreadToken(NULL, rest_imp));
    CHECK(pWcsGpCanInstallOrUninstallProfiles(&sentinel) == HR_ACCESSDENIED_);
    CHECK(sentinel == (BOOL)0x12345678u);
    CHECK(pRevertToSelf());
    CHECK(CloseHandle(rest_imp));
    CHECK(CloseHandle(rest_tok));

    HANDLE wr_tok = NULL;
    HANDLE wr_imp = NULL;
    CHECK(pCreateRestrictedToken(
              proc_tok, WRITE_RESTRICTED_, 0u, NULL, 0u, NULL, 1u, &restrict_guests, &wr_tok));
    CHECK(pDuplicateToken(wr_tok, SEC_IMP_, &wr_imp));
    CHECK(pSetThreadToken(NULL, wr_imp));
    allowed = 99;
    CHECK(pWcsGpCanInstallOrUninstallProfiles(&allowed) == HR_OK_ && allowed == FALSE);
    CHECK(pRevertToSelf());
    CHECK(CloseHandle(wr_imp));
    CHECK(CloseHandle(wr_tok));

    // SecurityAnonymous impersonation level is denied.
    HANDLE anon_lvl_tok = NULL;
    CHECK(pDuplicateToken(proc_tok, SEC_ANON_, &anon_lvl_tok));
    CHECK(pSetThreadToken(NULL, anon_lvl_tok));
    CHECK(pWcsGpCanInstallOrUninstallProfiles(&sentinel) == HR_ACCESSDENIED_);
    CHECK(pRevertToSelf());
    CHECK(CloseHandle(anon_lvl_tok));
    CHECK(CloseHandle(proc_tok));

    // Explicit DENY ACE, empty DACL, and write-only DACL deny KEY_READ without fallback.
    CHECK(set_policy_sddl(HKEY_LOCAL_MACHINE, L"D:(D;;KR;;;WD)(A;;KA;;;BU)"));
    CHECK(pWcsGpCanInstallOrUninstallProfiles(&sentinel) == HR_ACCESSDENIED_);
    CHECK(sentinel == (BOOL)0x12345678u);

    CHECK(set_policy_sddl(HKEY_LOCAL_MACHINE, L"D:"));
    CHECK(pWcsGpCanInstallOrUninstallProfiles(&sentinel) == HR_ACCESSDENIED_);

    CHECK(set_policy_sddl(HKEY_LOCAL_MACHINE, L"D:(A;;KW;;;BU)"));
    CHECK(pWcsGpCanInstallOrUninstallProfiles(&sentinel) == HR_ACCESSDENIED_);

    // ImpersonateAnonymousToken is denied even when the policy key has no explicit SD.
    cleanup_policy_keys();
    CHECK(set_policy_dword(HKEY_CURRENT_USER, 1u));
    CHECK(pImpersonateAnonymousToken(GetCurrentThread()));
    CHECK(pWcsGpCanInstallOrUninstallProfiles(&sentinel) == HR_ACCESSDENIED_);
    CHECK(sentinel == (BOOL)0x12345678u);
    CHECK(pRevertToSelf());
    CHECK(pWcsGpCanInstallOrUninstallProfiles(&allowed) == HR_OK_ && allowed == FALSE);

    // 5. Positive: userenv critical policy section & GP notification coordination.
    cleanup_policy_keys();
    HANDLE gp_event = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(gp_event != NULL);
    CHECK(pRegisterGPNotification(gp_event, TRUE));
    HANDLE outer_sec = pEnterCriticalPolicySection(TRUE);
    CHECK(outer_sec != NULL);
    CHECK(set_policy_dword(HKEY_LOCAL_MACHINE, 1u));
    CHECK(WaitForSingleObject(gp_event, 0u) == WAIT_TIMEOUT);
    allowed = TRUE;
    CHECK(pWcsGpCanInstallOrUninstallProfiles(&allowed) == HR_OK_ && allowed == FALSE);
    CHECK(WaitForSingleObject(gp_event, 0u) == WAIT_TIMEOUT);
    CHECK(pLeaveCriticalPolicySection(outer_sec));
    CHECK(WaitForSingleObject(gp_event, 0u) == WAIT_OBJECT_0);
    CHECK(pUnregisterGPNotification(gp_event));
    CHECK(CloseHandle(gp_event));

    // 6. Negative: invalid, undersized, read-only, straddling, and NOACCESS output pointers.
    cleanup_policy_keys();
    SetLastError(0x24681357u);
    CHECK(pWcsGpCanInstallOrUninstallProfiles(NULL) == HR_INVALIDARG_);
    CHECK(pWcsGpCanInstallOrUninstallProfiles((BOOL *)(uintptr_t)0x1000u) == HR_INVALIDARG_);
    CHECK(pWcsGpCanInstallOrUninstallProfiles((BOOL *)(uintptr_t)~(uintptr_t)0u) == HR_INVALIDARG_);

    BYTE *tiny = (BYTE *)HeapAlloc(GetProcessHeap(), 0u, 3u);
    CHECK(tiny != NULL);
    tiny[0] = 0x77u;
    tiny[1] = 0x77u;
    tiny[2] = 0x77u;
    CHECK(pWcsGpCanInstallOrUninstallProfiles((BOOL *)(void *)tiny) == HR_INVALIDARG_);
    CHECK(tiny[0] == 0x77u && tiny[1] == 0x77u && tiny[2] == 0x77u);
    CHECK(HeapFree(GetProcessHeap(), 0u, tiny));

    const size_t span = 0x20000u;
    const size_t half = 0x10000u;
    BYTE *pages = (BYTE *)VirtualAlloc(NULL, span, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(pages != NULL);
    wr_u32_unaligned(pages + half - 4u, 0x11223344u);
    wr_u32_unaligned(pages + half, 0xDEADBEEFu);

    DWORD old_prot = 0u;
    CHECK(VirtualProtect(pages + half, half, PAGE_READONLY, &old_prot));
    CHECK(pWcsGpCanInstallOrUninstallProfiles((BOOL *)(void *)(pages + half)) == HR_INVALIDARG_);
    CHECK(rd_u32_unaligned(pages + half) == 0xDEADBEEFu);

    CHECK(pWcsGpCanInstallOrUninstallProfiles((BOOL *)(void *)(pages + half - 2u)) == HR_INVALIDARG_);
    CHECK(rd_u32_unaligned(pages + half - 4u) == 0x11223344u);

    CHECK(VirtualProtect(pages + half, half, PAGE_NOACCESS, &old_prot));
    CHECK(pWcsGpCanInstallOrUninstallProfiles((BOOL *)(void *)(pages + half)) == HR_INVALIDARG_);
    CHECK(VirtualFree(pages, 0u, MEM_RELEASE));
    CHECK(GetLastError() == 0x24681357u);

    CHECK(FreeLibrary(userenv));
    CHECK(FreeLibrary(advapi));
    CHECK(FreeLibrary(mscms));
    puts("PASS zero_auth175");
    return 0;
}
