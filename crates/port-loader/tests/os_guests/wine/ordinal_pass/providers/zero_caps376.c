// Dynamic Win64 guest test for retail-verified guest-local capability exports:
//   sechost.dll!CapabilityCheck                    (retail RVA 0x208a0)
//   sechost.dll!CapabilityCheckForSingleSessionSku (retail RVA 0x481c0)
// (crates/win32-rt/src/misc/sechost/caps376.rs).
// Verifies Win64 3-arg NTSTATUS + 1-byte PBOOLEAN ABI, positive and negative
// read-only guest token membership checks (effective, impersonation, restricted
// disabled-Interactive, disabled-TokenUser, restricting-SIDs, WRITE_RESTRICTED,
// and guest license overrides), token error codes, unaligned inputs/outputs with
// 1-byte canary protection, LastError preservation, 0x7FFF length bounds, and
// 0x4000-stride PAGE_NOACCESS / PAGE_READONLY guard pages.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <wchar.h>

#define LOAD(dll, type, var, sym)                               \
    type var = (type)(void *)GetProcAddress((dll), #sym);       \
    CHECK((var) != NULL)

#define Z_STATUS_SUCCESS                 ((LONG)0x00000000L)
#define Z_STATUS_UNSUCCESSFUL            ((LONG)0xC0000001L)
#define Z_STATUS_ACCESS_VIOLATION        ((LONG)0xC0000005L)
#define Z_STATUS_INVALID_HANDLE          ((LONG)0xC0000008L)
#define Z_STATUS_INVALID_PARAMETER       ((LONG)0xC000000DL)
#define Z_STATUS_ACCESS_DENIED           ((LONG)0xC0000022L)
#define Z_STATUS_OBJECT_TYPE_MISMATCH    ((LONG)0xC0000024L)
#define Z_STATUS_NO_IMPERSONATION_TOKEN  ((LONG)0xC000005CL)
#define Z_STATUS_NO_TOKEN                ((LONG)0xC000007CL)
#define Z_STATUS_BAD_IMPERSONATION_LEVEL ((LONG)0xC00000A5L)
#define Z_STATUS_CANT_OPEN_ANONYMOUS     ((LONG)0xC00000A6L)

#define Z_TOKEN_DUPLICATE                0x0002u
#define Z_TOKEN_QUERY                    0x0008u
#define Z_TOKEN_ALL_ACCESS               0x000F01FFu
#define Z_TOKEN_IMPERSONATION            2u
#define Z_SECURITY_ANONYMOUS             0u
#define Z_SECURITY_IDENTIFICATION        1u
#define Z_SECURITY_IMPERSONATION         2u
#define Z_SECURITY_DELEGATION            3u
#define Z_WRITE_RESTRICTED               0x00000008u
#define Z_TOKEN_USER_CLASS               1u

#define Z_PAGE_STRIDE                    0x4000u
#define Z_MAX_CAP_UNITS                  0x7FFFu

typedef LONG (WINAPI *fn_CapabilityCheck)(HANDLE, LPCWSTR, BYTE *);
typedef LONG (WINAPI *fn_CapabilityCheckForSingleSessionSku)(HANDLE, LPCWSTR, BYTE *);

typedef BOOL (WINAPI *fn_OpenProcessToken)(HANDLE, DWORD, PHANDLE);
typedef BOOL (WINAPI *fn_DuplicateTokenEx)(HANDLE, DWORD, LPVOID, DWORD, DWORD, PHANDLE);
typedef BOOL (WINAPI *fn_GetTokenInformation)(HANDLE, DWORD, LPVOID, DWORD, LPDWORD);
typedef BOOL (WINAPI *fn_CreateRestrictedToken)(
    HANDLE, DWORD, DWORD, const void *, DWORD, const void *, DWORD, const void *, PHANDLE);
typedef BOOL (WINAPI *fn_SetThreadToken)(const HANDLE *, HANDLE);
typedef BOOL (WINAPI *fn_ImpersonateSelf)(DWORD);
typedef BOOL (WINAPI *fn_ImpersonateAnonymousToken)(HANDLE);
typedef BOOL (WINAPI *fn_RevertToSelf)(void);

typedef LONG (WINAPI *fn_RegCreateKeyExW)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPVOID, PHKEY, LPDWORD);
typedef LONG (WINAPI *fn_RegSetValueExW)(
    HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *fn_RegDeleteValueW)(HKEY, LPCWSTR);
typedef LONG (WINAPI *fn_RegCloseKey)(HKEY);

typedef struct {
    const void *Sid;
    DWORD Attributes;
    DWORD Pad;
} Z_SID_AND_ATTRIBUTES;

_Static_assert(sizeof(Z_SID_AND_ATTRIBUTES) == 16, "SID_AND_ATTRIBUTES size");

// S-1-5-4 (NT AUTHORITY\INTERACTIVE)
static const BYTE kSidInteractive[12] = {
    1, 1, 0, 0, 0, 0, 0, 5, 4, 0, 0, 0
};

static const WCHAR kLicenseSubkey[] = L"Software\\Wine\\LicenseInformation";
static const WCHAR kPolicyValueName[] = L"Security-System-Capability-ZeroCaps376Policy";
static const WCHAR kPolicyCapName[] = L"ZeroCaps376Policy";

typedef struct {
    fn_RevertToSelf revert;
    fn_RegDeleteValueW reg_del_val;
    fn_RegCloseKey reg_close;
    HKEY lic_key;
    int lic_value_set;
    HANDLE handles[12];
    size_t handle_count;
    void *guard_region;
    WCHAR *long_buf;
} CleanupCtx;

static void track_handle(CleanupCtx *ctx, HANDLE h) {
    if (h != NULL && ctx->handle_count < (sizeof(ctx->handles) / sizeof(ctx->handles[0]))) {
        ctx->handles[ctx->handle_count++] = h;
    }
}

static void cleanup_guest(CleanupCtx *ctx) {
    if (ctx->revert != NULL) {
        ctx->revert();
    }
    if (ctx->lic_value_set && ctx->lic_key != NULL && ctx->reg_del_val != NULL) {
        ctx->reg_del_val(ctx->lic_key, kPolicyValueName);
        ctx->lic_value_set = 0;
    }
    if (ctx->lic_key != NULL && ctx->reg_close != NULL) {
        ctx->reg_close(ctx->lic_key);
        ctx->lic_key = NULL;
    }
    for (size_t i = 0; i < ctx->handle_count; ++i) {
        if (ctx->handles[i] != NULL) {
            CloseHandle(ctx->handles[i]);
            ctx->handles[i] = NULL;
        }
    }
    ctx->handle_count = 0;
    if (ctx->guard_region != NULL) {
        VirtualFree(ctx->guard_region, 0, MEM_RELEASE);
        ctx->guard_region = NULL;
    }
    if (ctx->long_buf != NULL) {
        free(ctx->long_buf);
        ctx->long_buf = NULL;
    }
}

#define CHECK_CLEAN(expr) do {                                                \
    if (!(expr)) {                                                            \
        DWORD err_code = GetLastError();                                      \
        cleanup_guest(&ctx);                                                  \
        fprintf(stderr, "FAIL: line %d: %s (last error %lu)\n",               \
                __LINE__, #expr, err_code);                                   \
        return 1;                                                             \
    }                                                                         \
} while (0)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE sechost = LoadLibraryA("sechost.dll");
    HMODULE advapi = LoadLibraryA("advapi32.dll");
    CHECK(sechost != NULL && advapi != NULL);
    CHECK(is_port_builtin(sechost) && is_port_builtin(advapi));

    LOAD(sechost, fn_CapabilityCheck, pCapabilityCheck, CapabilityCheck);
    LOAD(sechost, fn_CapabilityCheckForSingleSessionSku, pSingleSku, CapabilityCheckForSingleSessionSku);

    LOAD(advapi, fn_OpenProcessToken, pOpenProcessToken, OpenProcessToken);
    LOAD(advapi, fn_DuplicateTokenEx, pDuplicateTokenEx, DuplicateTokenEx);
    LOAD(advapi, fn_GetTokenInformation, pGetTokenInformation, GetTokenInformation);
    LOAD(advapi, fn_CreateRestrictedToken, pCreateRestrictedToken, CreateRestrictedToken);
    LOAD(advapi, fn_SetThreadToken, pSetThreadToken, SetThreadToken);
    LOAD(advapi, fn_ImpersonateSelf, pImpersonateSelf, ImpersonateSelf);
    LOAD(advapi, fn_ImpersonateAnonymousToken, pImpersonateAnonymousToken, ImpersonateAnonymousToken);
    LOAD(advapi, fn_RevertToSelf, pRevertToSelf, RevertToSelf);
    LOAD(advapi, fn_RegCreateKeyExW, pRegCreateKeyExW, RegCreateKeyExW);
    LOAD(advapi, fn_RegSetValueExW, pRegSetValueExW, RegSetValueExW);
    LOAD(advapi, fn_RegDeleteValueW, pRegDeleteValueW, RegDeleteValueW);
    LOAD(advapi, fn_RegCloseKey, pRegCloseKey, RegCloseKey);

    CleanupCtx ctx;
    memset(&ctx, 0, sizeof(ctx));
    ctx.revert = pRevertToSelf;
    ctx.reg_del_val = pRegDeleteValueW;
    ctx.reg_close = pRegCloseKey;

    // 1. Positive effective-token checks (legacy, mixed-case, hashed, empty, -6) + LastError.
    SetLastError(0x2468u);
    BYTE slot[3] = { 0xA5, 0x00, 0xA5 };
    BYTE unaligned_name[64];
    memset(unaligned_name, 0x5A, sizeof(unaligned_name));
    static const WCHAR kLegacyMixed[] = L"InTeRnEtClIeNt";
    memcpy(unaligned_name + 1, kLegacyMixed, sizeof(kLegacyMixed));
    CHECK_CLEAN(pCapabilityCheck(NULL, (LPCWSTR)(unaligned_name + 1), &slot[1]) == Z_STATUS_SUCCESS);
    CHECK_CLEAN(slot[0] == 0xA5 && slot[1] == 1 && slot[2] == 0xA5);
    CHECK_CLEAN(GetLastError() == 0x2468u);

    BYTE has = 0;
    CHECK_CLEAN(pCapabilityCheck(NULL, L"lpacServicesManagement", &has) == Z_STATUS_SUCCESS);
    CHECK_CLEAN(has == 1);

    has = 0;
    CHECK_CLEAN(pCapabilityCheck(NULL, L"", &has) == Z_STATUS_SUCCESS);
    CHECK_CLEAN(has == 1);

    slot[0] = 0x5A; slot[1] = 0x00; slot[2] = 0x5A;
    CHECK_CLEAN(pSingleSku(NULL, L"documentsLibrary", &slot[1]) == Z_STATUS_SUCCESS);
    CHECK_CLEAN(slot[0] == 0x5A && slot[1] == 1 && slot[2] == 0x5A);

    // SingleSessionSku accepts NULL CapabilityName as empty UNICODE_STRING (retail 0x481d1).
    has = 0;
    CHECK_CLEAN(pSingleSku(NULL, NULL, &has) == Z_STATUS_SUCCESS);
    CHECK_CLEAN(has == 1);

    // Pseudo-handle GetCurrentThreadEffectiveToken (-6) works directly.
    has = 0;
    CHECK_CLEAN(pCapabilityCheck((HANDLE)(intptr_t)-6, L"internetClient", &has) == Z_STATUS_SUCCESS);
    CHECK_CLEAN(has == 1);
    CHECK_CLEAN(GetLastError() == 0x2468u);

    // 2. Open process token, query live TokenUser SID, and test explicit impersonation levels.
    HANDLE primary = NULL;
    CHECK_CLEAN(pOpenProcessToken(GetCurrentProcess(), Z_TOKEN_ALL_ACCESS, &primary));
    track_handle(&ctx, primary);

    BYTE user_buf[128];
    DWORD user_len = 0;
    CHECK_CLEAN(pGetTokenInformation(primary, Z_TOKEN_USER_CLASS, user_buf, sizeof(user_buf), &user_len));
    const void *user_sid = NULL;
    memcpy(&user_sid, user_buf, sizeof(user_sid));
    CHECK_CLEAN(user_sid != NULL);

    for (DWORD lvl = Z_SECURITY_IDENTIFICATION; lvl <= Z_SECURITY_DELEGATION; ++lvl) {
        HANDLE imp = NULL;
        CHECK_CLEAN(pDuplicateTokenEx(primary, Z_TOKEN_QUERY, NULL, lvl, Z_TOKEN_IMPERSONATION, &imp));
        has = 0;
        LONG st1 = pCapabilityCheck(imp, L"internetClient", &has);
        BYTE has2 = 0;
        LONG st2 = pSingleSku(imp, L"lpacServicesManagement", &has2);
        CloseHandle(imp);
        CHECK_CLEAN(st1 == Z_STATUS_SUCCESS && has == 1);
        CHECK_CLEAN(st2 == Z_STATUS_SUCCESS && has2 == 1);
    }

    // 3. Negative read-only check #1: disable S-1-5-4 (Interactive) via CreateRestrictedToken.
    Z_SID_AND_ATTRIBUTES disable_interactive;
    disable_interactive.Sid = kSidInteractive;
    disable_interactive.Attributes = 0;
    disable_interactive.Pad = 0;

    HANDLE r1_pri = NULL, r1_imp = NULL;
    CHECK_CLEAN(pCreateRestrictedToken(primary, 0, 1, &disable_interactive, 0, NULL, 0, NULL, &r1_pri));
    track_handle(&ctx, r1_pri);
    CHECK_CLEAN(pDuplicateTokenEx(r1_pri, Z_TOKEN_ALL_ACCESS, NULL, Z_SECURITY_IMPERSONATION, Z_TOKEN_IMPERSONATION, &r1_imp));
    track_handle(&ctx, r1_imp);

    slot[0] = 0xC3; slot[1] = 0xCC; slot[2] = 0xC3;
    CHECK_CLEAN(pCapabilityCheck(r1_imp, L"internetClient", &slot[1]) == Z_STATUS_SUCCESS);
    CHECK_CLEAN(slot[0] == 0xC3 && slot[1] == 0 && slot[2] == 0xC3);

    has = 0xCC;
    CHECK_CLEAN(pSingleSku(r1_imp, L"lpacServicesManagement", &has) == Z_STATUS_SUCCESS);
    CHECK_CLEAN(has == 0);

    // Impersonating the restricted token makes NULL and -5 report FALSE, then RevertToSelf restores TRUE.
    CHECK_CLEAN(pSetThreadToken(NULL, r1_imp));
    has = 0xCC;
    CHECK_CLEAN(pCapabilityCheck(NULL, L"internetClient", &has) == Z_STATUS_SUCCESS);
    CHECK_CLEAN(has == 0);
    has = 0xCC;
    CHECK_CLEAN(pCapabilityCheck((HANDLE)(intptr_t)-5, L"internetClient", &has) == Z_STATUS_SUCCESS);
    CHECK_CLEAN(has == 0);
    has = 0xCC;
    CHECK_CLEAN(pSingleSku(NULL, L"internetClient", &has) == Z_STATUS_SUCCESS);
    CHECK_CLEAN(has == 0);
    CHECK_CLEAN(pRevertToSelf());

    has = 0;
    CHECK_CLEAN(pCapabilityCheck(NULL, L"internetClient", &has) == Z_STATUS_SUCCESS);
    CHECK_CLEAN(has == 1);

    // 4. Negative read-only check #2: disable live TokenUser while keeping S-1-5-4 enabled
    //    (exercises RtlCheckTokenCapability DACL denial).
    Z_SID_AND_ATTRIBUTES disable_user;
    disable_user.Sid = user_sid;
    disable_user.Attributes = 0;
    disable_user.Pad = 0;

    HANDLE r2_pri = NULL, r2_imp = NULL;
    CHECK_CLEAN(pCreateRestrictedToken(primary, 0, 1, &disable_user, 0, NULL, 0, NULL, &r2_pri));
    track_handle(&ctx, r2_pri);
    CHECK_CLEAN(pDuplicateTokenEx(r2_pri, Z_TOKEN_QUERY, NULL, Z_SECURITY_IMPERSONATION, Z_TOKEN_IMPERSONATION, &r2_imp));
    track_handle(&ctx, r2_imp);

    has = 0xCC;
    CHECK_CLEAN(pCapabilityCheck(r2_imp, L"internetClient", &has) == Z_STATUS_SUCCESS);
    CHECK_CLEAN(has == 0);
    has = 0xCC;
    CHECK_CLEAN(pSingleSku(r2_imp, L"lpacServicesManagement", &has) == Z_STATUS_SUCCESS);
    CHECK_CLEAN(has == 0);

    // 5. Negative read-only check #3: restricting SIDs = [S-1-5-4] (without TokenUser),
    //    both normal and WRITE_RESTRICTED; vs positive restricting SIDs = [S-1-5-4, TokenUser].
    Z_SID_AND_ATTRIBUTES restrict_interactive[1];
    restrict_interactive[0].Sid = kSidInteractive;
    restrict_interactive[0].Attributes = 0;
    restrict_interactive[0].Pad = 0;

    HANDLE r3_pri = NULL, r3_imp = NULL;
    CHECK_CLEAN(pCreateRestrictedToken(primary, 0, 0, NULL, 0, NULL, 1, restrict_interactive, &r3_pri));
    track_handle(&ctx, r3_pri);
    CHECK_CLEAN(pDuplicateTokenEx(r3_pri, Z_TOKEN_QUERY, NULL, Z_SECURITY_IMPERSONATION, Z_TOKEN_IMPERSONATION, &r3_imp));
    track_handle(&ctx, r3_imp);

    has = 0xCC;
    CHECK_CLEAN(pCapabilityCheck(r3_imp, L"internetClient", &has) == Z_STATUS_SUCCESS);
    CHECK_CLEAN(has == 0);

    HANDLE r4_pri = NULL, r4_imp = NULL;
    CHECK_CLEAN(pCreateRestrictedToken(primary, Z_WRITE_RESTRICTED, 0, NULL, 0, NULL, 1, restrict_interactive, &r4_pri));
    track_handle(&ctx, r4_pri);
    CHECK_CLEAN(pDuplicateTokenEx(r4_pri, Z_TOKEN_QUERY, NULL, Z_SECURITY_IMPERSONATION, Z_TOKEN_IMPERSONATION, &r4_imp));
    track_handle(&ctx, r4_imp);

    has = 0xCC;
    CHECK_CLEAN(pCapabilityCheck(r4_imp, L"internetClient", &has) == Z_STATUS_SUCCESS);
    CHECK_CLEAN(has == 0);

    Z_SID_AND_ATTRIBUTES restrict_both[2];
    restrict_both[0].Sid = kSidInteractive;
    restrict_both[0].Attributes = 0;
    restrict_both[0].Pad = 0;
    restrict_both[1].Sid = user_sid;
    restrict_both[1].Attributes = 0;
    restrict_both[1].Pad = 0;

    HANDLE r5_pri = NULL, r5_imp = NULL;
    CHECK_CLEAN(pCreateRestrictedToken(primary, 0, 0, NULL, 0, NULL, 2, restrict_both, &r5_pri));
    track_handle(&ctx, r5_pri);
    CHECK_CLEAN(pDuplicateTokenEx(r5_pri, Z_TOKEN_QUERY, NULL, Z_SECURITY_IMPERSONATION, Z_TOKEN_IMPERSONATION, &r5_imp));
    track_handle(&ctx, r5_imp);

    has = 0;
    CHECK_CLEAN(pCapabilityCheck(r5_imp, L"internetClient", &has) == Z_STATUS_SUCCESS);
    CHECK_CLEAN(has == 1);

    // 6. Guest license policy override under HKLM\Software\Wine\LicenseInformation.
    DWORD disp = 0;
    CHECK_CLEAN(pRegCreateKeyExW(
        HKEY_LOCAL_MACHINE, kLicenseSubkey, 0, NULL, 0,
        KEY_QUERY_VALUE | KEY_SET_VALUE, NULL, &ctx.lic_key, &disp) == 0);

    static const WCHAR kIu[] = L"IU";
    static const WCHAR kDo[] = L"DO";
    static const WCHAR kBad[] = L"BAD";

    CHECK_CLEAN(pRegSetValueExW(
        ctx.lic_key, kPolicyValueName, 0, REG_SZ, (const BYTE *)kIu, (DWORD)sizeof(kIu)) == 0);
    ctx.lic_value_set = 1;
    has = 0xCC;
    CHECK_CLEAN(pCapabilityCheck(NULL, kPolicyCapName, &has) == Z_STATUS_SUCCESS);
    CHECK_CLEAN(has == 0);

    CHECK_CLEAN(pRegSetValueExW(
        ctx.lic_key, kPolicyValueName, 0, REG_SZ, (const BYTE *)kDo, (DWORD)sizeof(kDo)) == 0);
    has = 0xCC;
    CHECK_CLEAN(pSingleSku(NULL, kPolicyCapName, &has) == Z_STATUS_SUCCESS);
    CHECK_CLEAN(has == 0);

    CHECK_CLEAN(pRegSetValueExW(
        ctx.lic_key, kPolicyValueName, 0, REG_SZ, (const BYTE *)kBad, (DWORD)sizeof(kBad)) == 0);
    has = 0xCC;
    CHECK_CLEAN(pCapabilityCheck(NULL, kPolicyCapName, &has) == Z_STATUS_UNSUCCESSFUL);
    CHECK_CLEAN(has == 0);

    CHECK_CLEAN(pRegDeleteValueW(ctx.lic_key, kPolicyValueName) == 0);
    ctx.lic_value_set = 0;
    CHECK_CLEAN(pRegCloseKey(ctx.lic_key) == 0);
    ctx.lic_key = NULL;

    has = 0;
    CHECK_CLEAN(pCapabilityCheck(NULL, kPolicyCapName, &has) == Z_STATUS_SUCCESS);
    CHECK_CLEAN(has == 1);

    // 7. Token error & handle validation checks + LastError preservation.
    SetLastError(0x7654u);
    has = 0xAA;
    CHECK_CLEAN(pCapabilityCheck(primary, L"internetClient", &has) == Z_STATUS_NO_IMPERSONATION_TOKEN);
    CHECK_CLEAN(has == 0);
    has = 0xAA;
    CHECK_CLEAN(pCapabilityCheck((HANDLE)(intptr_t)-4, L"internetClient", &has) == Z_STATUS_NO_IMPERSONATION_TOKEN);
    CHECK_CLEAN(has == 0);
    has = 0xAA;
    CHECK_CLEAN(pCapabilityCheck((HANDLE)(intptr_t)-5, L"internetClient", &has) == Z_STATUS_NO_TOKEN);
    CHECK_CLEAN(has == 0);
    CHECK_CLEAN(GetLastError() == 0x7654u);

    HANDLE anon_imp = NULL;
    CHECK_CLEAN(pDuplicateTokenEx(primary, Z_TOKEN_QUERY, NULL, Z_SECURITY_ANONYMOUS, Z_TOKEN_IMPERSONATION, &anon_imp));
    has = 0xAA;
    LONG st_anon = pCapabilityCheck(anon_imp, L"internetClient", &has);
    CloseHandle(anon_imp);
    CHECK_CLEAN(st_anon == Z_STATUS_BAD_IMPERSONATION_LEVEL && has == 0);

    HANDLE no_query = NULL;
    CHECK_CLEAN(pDuplicateTokenEx(primary, Z_TOKEN_DUPLICATE, NULL, Z_SECURITY_IMPERSONATION, Z_TOKEN_IMPERSONATION, &no_query));
    has = 0xAA;
    LONG st_nq = pCapabilityCheck(no_query, L"internetClient", &has);
    CloseHandle(no_query);
    CHECK_CLEAN(st_nq == Z_STATUS_ACCESS_DENIED && has == 0);

    HANDLE ev = CreateEventW(NULL, FALSE, FALSE, NULL);
    CHECK_CLEAN(ev != NULL);
    has = 0xAA;
    LONG st_ev = pCapabilityCheck(ev, L"internetClient", &has);
    CloseHandle(ev);
    CHECK_CLEAN(st_ev == Z_STATUS_OBJECT_TYPE_MISMATCH && has == 0);

    has = 0xAA;
    CHECK_CLEAN(pCapabilityCheck((HANDLE)(uintptr_t)0xDEAD, L"internetClient", &has) == Z_STATUS_INVALID_HANDLE);
    CHECK_CLEAN(has == 0);

    CHECK_CLEAN(pImpersonateAnonymousToken(GetCurrentThread()));
    has = 0xAA;
    CHECK_CLEAN(pCapabilityCheck(NULL, L"internetClient", &has) == Z_STATUS_CANT_OPEN_ANONYMOUS);
    CHECK_CLEAN(has == 0);
    CHECK_CLEAN(pRevertToSelf());

    CHECK_CLEAN(pImpersonateSelf(Z_SECURITY_IDENTIFICATION));
    SetLastError(0x7654u);
    has = 0xAA;
    CHECK_CLEAN(pCapabilityCheck(NULL, L"internetClient", &has) == Z_STATUS_BAD_IMPERSONATION_LEVEL);
    CHECK_CLEAN(has == 0);
    CHECK_CLEAN(GetLastError() == 0x7654u);
    CHECK_CLEAN(pRevertToSelf());

    // 8. Parameter checks, 0x7FFF length bound, and 0x4000-stride guard pages.
    BYTE canary = 0x7E;
    CHECK_CLEAN(pCapabilityCheck(NULL, NULL, &canary) == Z_STATUS_INVALID_PARAMETER);
    CHECK_CLEAN(canary == 0x7E);
    CHECK_CLEAN(pCapabilityCheck(NULL, L"internetClient", NULL) == Z_STATUS_INVALID_PARAMETER);
    CHECK_CLEAN(pSingleSku(NULL, L"internetClient", NULL) == Z_STATUS_INVALID_PARAMETER);

    ctx.long_buf = (WCHAR *)malloc((Z_MAX_CAP_UNITS + 1u) * sizeof(WCHAR));
    CHECK_CLEAN(ctx.long_buf != NULL);
    for (size_t i = 0; i < Z_MAX_CAP_UNITS; ++i) {
        ctx.long_buf[i] = L'a';
    }
    ctx.long_buf[Z_MAX_CAP_UNITS] = 0;
    canary = 0x7E;
    CHECK_CLEAN(pCapabilityCheck(NULL, ctx.long_buf, &canary) == Z_STATUS_INVALID_PARAMETER);
    CHECK_CLEAN(canary == 0x7E);
    has = 0;
    CHECK_CLEAN(pSingleSku(NULL, ctx.long_buf, &has) == Z_STATUS_SUCCESS);
    CHECK_CLEAN(has == 1);

    ctx.guard_region = VirtualAlloc(NULL, Z_PAGE_STRIDE * 3u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK_CLEAN(ctx.guard_region != NULL);
    BYTE *page1 = (BYTE *)ctx.guard_region + Z_PAGE_STRIDE;
    BYTE *page2 = (BYTE *)ctx.guard_region + Z_PAGE_STRIDE * 2u;
    DWORD old_prot = 0;
    CHECK_CLEAN(VirtualProtect(page1, Z_PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    CHECK_CLEAN(VirtualProtect(page2, Z_PAGE_STRIDE, PAGE_READONLY, &old_prot));

    canary = 0x6D;
    CHECK_CLEAN(pCapabilityCheck(NULL, (LPCWSTR)page1, &canary) == Z_STATUS_ACCESS_VIOLATION);
    CHECK_CLEAN(canary == 0x6D);
    CHECK_CLEAN(pSingleSku(NULL, (LPCWSTR)page1, &canary) == Z_STATUS_ACCESS_VIOLATION);
    CHECK_CLEAN(canary == 0x6D);
    CHECK_CLEAN(pCapabilityCheck(NULL, L"internetClient", page2) == Z_STATUS_ACCESS_VIOLATION);
    CHECK_CLEAN(pSingleSku(NULL, L"internetClient", page1) == Z_STATUS_ACCESS_VIOLATION);

    // Exact NUL right before PAGE_NOACCESS succeeds without over-reading.
    static const WCHAR kShort[] = L"ok";
    BYTE *exact_end = page1 - sizeof(kShort);
    memcpy(exact_end, kShort, sizeof(kShort));
    has = 0;
    CHECK_CLEAN(pCapabilityCheck(NULL, (LPCWSTR)exact_end, &has) == Z_STATUS_SUCCESS);
    CHECK_CLEAN(has == 1);

    // Non-terminated UTF-16 straddling into PAGE_NOACCESS fails with STATUS_ACCESS_VIOLATION.
    static const WCHAR kNoNul[2] = { L'x', L'y' };
    BYTE *straddle = page1 - sizeof(kNoNul);
    memcpy(straddle, kNoNul, sizeof(kNoNul));
    canary = 0x4C;
    CHECK_CLEAN(pCapabilityCheck(NULL, (LPCWSTR)straddle, &canary) == Z_STATUS_ACCESS_VIOLATION);
    CHECK_CLEAN(canary == 0x4C);

    cleanup_guest(&ctx);
    puts("PASS zero_caps376");
    return 0;
}
