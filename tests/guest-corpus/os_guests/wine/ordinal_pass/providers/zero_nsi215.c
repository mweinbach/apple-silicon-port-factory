/* Dynamic Win64 guest test for retail Windows x64 nsi.dll object security
 * and live guest-local DACL enforcement (crates/win32-rt/src/misc/nsi/security215.rs):
 *   - NsiGetObjectSecurity (retail ord #14, RVA 0x2b60, IOCTL 0x120037, 0x30B struct)
 *   - NsiSetObjectSecurity (retail ord #24, RVA 0x2ba0, IOCTL 0x12003b, 0x30B struct)
 *
 * Strictly guest-local: exercises direct candidate probes, verified 0x30-byte
 * ABI layout, negative validation, 0x4000-stride guard/read-only page checks,
 * odd-aligned buffers with sentinel preservation, absolute & self-relative guest
 * SECURITY_DESCRIPTOR round-trips, HKLM\System\CurrentControlSet\Control\Nsi
 * backing, per-token AccessCheck differentiation (ImpersonateAnonymousToken /
 * RevertToSelf), and observable DACL enforcement across NSI persistent reads,
 * writes, resets, enumerations, table queries, and change notifications.
 */
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#ifndef ERROR_SUCCESS
#define ERROR_SUCCESS 0u
#endif
#ifndef ERROR_ACCESS_DENIED
#define ERROR_ACCESS_DENIED 5u
#endif
#ifndef ERROR_NOT_SUPPORTED
#define ERROR_NOT_SUPPORTED 50u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_INSUFFICIENT_BUFFER
#define ERROR_INSUFFICIENT_BUFFER 122u
#endif
#ifndef ERROR_IO_PENDING
#define ERROR_IO_PENDING 997u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS 998u
#endif
#ifndef ERROR_NOT_FOUND
#define ERROR_NOT_FOUND 1168u
#endif
#ifndef ERROR_PRIVILEGE_NOT_HELD
#define ERROR_PRIVILEGE_NOT_HELD 1314u
#endif
#ifndef ERROR_INVALID_SECURITY_DESCR
#define ERROR_INVALID_SECURITY_DESCR 1338u
#endif

#define PAGE_STRIDE 0x4000u

#define MIT_GUID 1u

#define NSI_IP_COMPARTMENT_TABLE 2u
#define NSI_IP_UNICAST_TABLE     10u
#define NSI_PARAM_TYPE_RW        0u

#define NSI_SET_CREATE_ONLY   1u
#define NSI_SET_CREATE_OR_SET 2u
#define NSI_SET_DELETE        3u
#define NSI_SET_RESET         4u

#define NSI_ACCESS_READ  0x00020019u
#define NSI_ACCESS_WRITE 0x0002001Fu
#define NSI_ACCESS_RESET 0x0003001Fu

typedef struct {
    WORD  Length;
    WORD  Pad;
    DWORD Type;
    GUID  Guid;
} G_NPI_MODULEID;

typedef struct {
    DWORD                 ModuleHandle;
    DWORD                 Pad0;
    const G_NPI_MODULEID *ModuleId;
    DWORD                 ObjectIndex;
    DWORD                 Pad1;
    DWORD                 SecurityInformation;
    DWORD                 Pad2;
    void                 *SecurityDescriptor;
    DWORD                 SecurityDescriptorLength;
    DWORD                 Pad3;
} G_NSI_OBJECT_SECURITY;

_Static_assert(sizeof(G_NPI_MODULEID) == 24, "NPI_MODULEID size");
_Static_assert(sizeof(G_NSI_OBJECT_SECURITY) == 0x30, "NSI_OBJECT_SECURITY size");
_Static_assert(offsetof(G_NSI_OBJECT_SECURITY, ModuleHandle) == 0x00, "ModuleHandle offset");
_Static_assert(offsetof(G_NSI_OBJECT_SECURITY, ModuleId) == 0x08, "ModuleId offset");
_Static_assert(offsetof(G_NSI_OBJECT_SECURITY, ObjectIndex) == 0x10, "ObjectIndex offset");
_Static_assert(offsetof(G_NSI_OBJECT_SECURITY, SecurityInformation) == 0x18, "SecInfo offset");
_Static_assert(offsetof(G_NSI_OBJECT_SECURITY, SecurityDescriptor) == 0x20, "SD offset");
_Static_assert(offsetof(G_NSI_OBJECT_SECURITY, SecurityDescriptorLength) == 0x28, "SDLen offset");

typedef DWORD (WINAPI *nsi_obj_sec_fn)(G_NSI_OBJECT_SECURITY *);
typedef DWORD (WINAPI *nsi_set_persist_fn)(
    DWORD, const G_NPI_MODULEID *, DWORD, const void *, DWORD, const void *, const void *, DWORD);
typedef DWORD (WINAPI *nsi_get_persist_fn)(
    const G_NPI_MODULEID *, DWORD, const void *, DWORD, void *, void *, DWORD);
typedef DWORD (WINAPI *nsi_enum_persist_fn)(
    DWORD, const G_NPI_MODULEID *, DWORD, void *, DWORD, void *, void *, DWORD, DWORD *);
typedef DWORD (WINAPI *nsi_alloc_persist_fn)(
    const G_NPI_MODULEID *, DWORD, void **, DWORD, void **, void **, DWORD, DWORD *);
typedef VOID  (WINAPI *nsi_free_persist_fn)(void *, void *, void *);
typedef DWORD (WINAPI *nsi_get_param_fn)(
    DWORD, const G_NPI_MODULEID *, DWORD, const void *, DWORD, DWORD, void *, DWORD, DWORD);
typedef DWORD (WINAPI *nsi_req_notify_fn)(
    DWORD, const G_NPI_MODULEID *, DWORD, void *, HANDLE *);
typedef DWORD (WINAPI *nsi_cancel_notify_fn)(void *);

typedef LONG (WINAPI *reg_create_w_fn)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LONG (WINAPI *reg_set_sec_fn)(HKEY, SECURITY_INFORMATION, PSECURITY_DESCRIPTOR);
typedef LONG (WINAPI *reg_del_key_w_fn)(HKEY, LPCWSTR);
typedef LONG (WINAPI *reg_del_val_w_fn)(HKEY, LPCWSTR);
typedef LONG (WINAPI *reg_close_fn)(HKEY);

typedef BOOL (WINAPI *sddl_to_sd_w_fn)(LPCWSTR, DWORD, PSECURITY_DESCRIPTOR *, PULONG);
typedef BOOL (WINAPI *valid_sd_fn)(PSECURITY_DESCRIPTOR);
typedef BOOL (WINAPI *init_sd_fn)(PSECURITY_DESCRIPTOR, DWORD);
typedef BOOL (WINAPI *set_dacl_fn)(PSECURITY_DESCRIPTOR, BOOL, PACL, BOOL);
typedef BOOL (WINAPI *get_dacl_fn)(PSECURITY_DESCRIPTOR, LPBOOL, PACL *, LPBOOL);
typedef BOOL (WINAPI *get_owner_fn)(PSECURITY_DESCRIPTOR, PSID *, LPBOOL);
typedef BOOL (WINAPI *get_ctrl_fn)(PSECURITY_DESCRIPTOR, PSECURITY_DESCRIPTOR_CONTROL, LPDWORD);
typedef BOOL (WINAPI *init_acl_fn)(PACL, DWORD, DWORD);
typedef BOOL (WINAPI *add_allow_ace_fn)(PACL, DWORD, DWORD, PSID);
typedef BOOL (WINAPI *alloc_sid_fn)(
    PSID_IDENTIFIER_AUTHORITY, BYTE, DWORD, DWORD, DWORD, DWORD, DWORD, DWORD, DWORD, DWORD, PSID *);
typedef PVOID (WINAPI *free_sid_fn)(PSID);
typedef BOOL (WINAPI *equal_sid_fn)(PSID, PSID);
typedef BOOL (WINAPI *impersonate_anon_fn)(HANDLE);
typedef BOOL (WINAPI *revert_self_fn)(void);

#define GET(mod, ty, var, sym) \
    ty var = (ty)(void *)GetProcAddress((mod), #sym); \
    CHECK((var) != NULL)

static G_NPI_MODULEID make_ms_module(DWORD suffix) {
    G_NPI_MODULEID m;
    memset(&m, 0, sizeof(m));
    m.Length = (WORD)sizeof(G_NPI_MODULEID);
    m.Type = MIT_GUID;
    m.Guid.Data1 = 0xEB004A00u + suffix;
    m.Guid.Data2 = 0x9B1Au;
    m.Guid.Data3 = 0x11D4u;
    m.Guid.Data4[0] = 0x91;
    m.Guid.Data4[1] = 0x23;
    m.Guid.Data4[2] = 0x00;
    m.Guid.Data4[3] = 0x50;
    m.Guid.Data4[4] = 0x04;
    m.Guid.Data4[5] = 0x77;
    m.Guid.Data4[6] = 0x59;
    m.Guid.Data4[7] = 0xBC;
    return m;
}

static int apply_sddl(
    nsi_obj_sec_fn pSetObjSec,
    sddl_to_sd_w_fn pSddlW,
    const G_NPI_MODULEID *mod,
    DWORD table,
    DWORD sec_info,
    LPCWSTR sddl,
    DWORD *out_rc
) {
    PSECURITY_DESCRIPTOR sd = NULL;
    ULONG sd_len = 0;
    if (!pSddlW(sddl, 1u, &sd, &sd_len) || sd == NULL) {
        return 0;
    }
    G_NSI_OBJECT_SECURITY req;
    memset(&req, 0, sizeof(req));
    req.ModuleId = mod;
    req.ObjectIndex = table;
    req.SecurityInformation = sec_info;
    req.SecurityDescriptor = sd;
    req.SecurityDescriptorLength = (DWORD)sd_len;
    *out_rc = pSetObjSec(&req);
    return LocalFree(sd) == NULL;
}

static int seed_nsi_key_sddl(
    reg_create_w_fn pRegCreateW,
    reg_set_sec_fn pRegSetSec,
    reg_close_fn pRegClose,
    sddl_to_sd_w_fn pSddlW,
    LPCWSTR subkey,
    LPCWSTR sddl
) {
    HKEY hkey = NULL;
    if (pRegCreateW(HKEY_LOCAL_MACHINE, subkey, 0u, NULL, 0u, KEY_ALL_ACCESS, NULL, &hkey, NULL)
        != ERROR_SUCCESS || hkey == NULL) {
        return 0;
    }
    PSECURITY_DESCRIPTOR sd = NULL;
    if (!pSddlW(sddl, 1u, &sd, NULL) || sd == NULL) {
        pRegClose(hkey);
        return 0;
    }
    LONG rc = pRegSetSec(hkey, DACL_SECURITY_INFORMATION, sd);
    HLOCAL freed = LocalFree(sd);
    LONG crc = pRegClose(hkey);
    return rc == ERROR_SUCCESS && freed == NULL && crc == ERROR_SUCCESS;
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE nsi = LoadLibraryW(L"nsi.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(k32 != NULL && nsi != NULL && adv != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(nsi) && is_port_builtin(adv));

    /* FIRST PROBE: resolve and directly call both candidate exports immediately. */
    GET(nsi, nsi_obj_sec_fn, pSetObjSec, NsiSetObjectSecurity);
    CHECK(pSetObjSec(NULL) == ERROR_INVALID_PARAMETER);
    GET(nsi, nsi_obj_sec_fn, pGetObjSec, NsiGetObjectSecurity);
    CHECK((void *)pGetObjSec != (void *)pSetObjSec);
    CHECK(pGetObjSec(NULL) == ERROR_INVALID_PARAMETER);

    /* Wine typo NsiObjectSecurity remains distinct (not called). */
    FARPROC pTypo = GetProcAddress(nsi, "NsiObjectSecurity");
    CHECK(pTypo != NULL && (void *)pTypo != (void *)pGetObjSec && (void *)pTypo != (void *)pSetObjSec);

    GET(nsi, nsi_set_persist_fn, pSetPersist, NsiSetAllPersistentParametersWithMask);
    GET(nsi, nsi_get_persist_fn, pGetPersist, NsiGetAllPersistentParametersWithMask);
    GET(nsi, nsi_enum_persist_fn, pEnumPersist, NsiEnumerateObjectsAllPersistentParametersWithMask);
    GET(nsi, nsi_alloc_persist_fn, pAllocPersist, NsiAllocateAndGetPersistentDataWithMaskTable);
    GET(nsi, nsi_free_persist_fn, pFreePersist, NsiFreePersistentDataWithMaskTable);
    GET(nsi, nsi_get_param_fn, pGetParam, NsiGetParameter);
    GET(nsi, nsi_req_notify_fn, pReqNotify, NsiRequestChangeNotification);
    GET(nsi, nsi_cancel_notify_fn, pCancelNotify, NsiCancelChangeNotification);

    GET(adv, reg_create_w_fn, pRegCreateW, RegCreateKeyExW);
    GET(adv, reg_set_sec_fn, pRegSetSec, RegSetKeySecurity);
    GET(adv, reg_del_key_w_fn, pRegDeleteKeyW, RegDeleteKeyW);
    GET(adv, reg_del_val_w_fn, pRegDeleteValueW, RegDeleteValueW);
    GET(adv, reg_close_fn, pRegClose, RegCloseKey);
    GET(adv, sddl_to_sd_w_fn, pSddlW, ConvertStringSecurityDescriptorToSecurityDescriptorW);
    GET(adv, valid_sd_fn, pValidSD, IsValidSecurityDescriptor);
    GET(adv, init_sd_fn, pInitSD, InitializeSecurityDescriptor);
    GET(adv, set_dacl_fn, pSetDacl, SetSecurityDescriptorDacl);
    GET(adv, get_dacl_fn, pGetDacl, GetSecurityDescriptorDacl);
    GET(adv, get_owner_fn, pGetOwner, GetSecurityDescriptorOwner);
    GET(adv, get_ctrl_fn, pGetCtrl, GetSecurityDescriptorControl);
    GET(adv, init_acl_fn, pInitAcl, InitializeAcl);
    GET(adv, add_allow_ace_fn, pAddAllowAce, AddAccessAllowedAce);
    GET(adv, alloc_sid_fn, pAllocSid, AllocateAndInitializeSid);
    GET(adv, free_sid_fn, pFreeSid, FreeSid);
    GET(adv, equal_sid_fn, pEqualSid, EqualSid);
    GET(adv, impersonate_anon_fn, pImpersonateAnon, ImpersonateAnonymousToken);
    GET(adv, revert_self_fn, pRevertToSelf, RevertToSelf);

    static const WCHAR kSubkeyV4Cmpt[] =
        L"System\\CurrentControlSet\\Control\\Nsi\\{eb004a00-9b1a-11d4-9123-0050047759bc}\\2";
    static const WCHAR kSubkeyV4Unicast[] =
        L"System\\CurrentControlSet\\Control\\Nsi\\{eb004a00-9b1a-11d4-9123-0050047759bc}\\10";
    static const WCHAR kValTestKey[] = L"0152157e"; /* 0x7e155201u LE */

    /* Ensure clean starting state for test keys. */
    pRegDeleteKeyW(HKEY_LOCAL_MACHINE, kSubkeyV4Cmpt);
    pRegDeleteKeyW(HKEY_LOCAL_MACHINE, kSubkeyV4Unicast);

    G_NPI_MODULEID mod_ipv4 = make_ms_module(0x00u);
    G_NPI_MODULEID mod_ipv6 = make_ms_module(0x01u);
    G_NPI_MODULEID mod_bad  = make_ms_module(0x77u);
    G_NPI_MODULEID mod_bad_len = mod_ipv4;
    mod_bad_len.Length = 8u;

    /* -----------------------------------------------------------------------
     * 1. Negative validation, guard pages, overlap, and default SD behavior
     * ----------------------------------------------------------------------- */
    PSECURITY_DESCRIPTOR sample_sd = NULL;
    ULONG sample_len = 0;
    CHECK(pSddlW(L"D:(A;;0xF003F;;;BA)(A;;0x20019;;;WD)", 1u, &sample_sd, &sample_len));
    CHECK(sample_sd != NULL && sample_len >= 20u);

    G_NSI_OBJECT_SECURITY req;
    memset(&req, 0, sizeof(req));
    req.ModuleHandle = 1u;
    req.ModuleId = &mod_ipv4;
    req.ObjectIndex = NSI_IP_COMPARTMENT_TABLE;
    req.SecurityInformation = DACL_SECURITY_INFORMATION;
    req.SecurityDescriptor = sample_sd;
    req.SecurityDescriptorLength = (DWORD)sample_len;
    CHECK(pSetObjSec(&req) == ERROR_NOT_SUPPORTED);
    CHECK(pGetObjSec(&req) == ERROR_NOT_SUPPORTED);

    req.ModuleHandle = 0u;
    req.ModuleId = NULL;
    CHECK(pSetObjSec(&req) == ERROR_INVALID_PARAMETER);
    CHECK(pGetObjSec(&req) == ERROR_INVALID_PARAMETER);

    req.ModuleId = &mod_bad_len;
    CHECK(pSetObjSec(&req) == ERROR_INVALID_PARAMETER);
    CHECK(pGetObjSec(&req) == ERROR_INVALID_PARAMETER);

    req.ModuleId = &mod_bad;
    CHECK(pSetObjSec(&req) == ERROR_NOT_SUPPORTED);
    CHECK(pGetObjSec(&req) == ERROR_NOT_SUPPORTED);

    req.ModuleId = &mod_ipv4;
    req.ObjectIndex = 999u;
    CHECK(pSetObjSec(&req) == ERROR_NOT_SUPPORTED);
    CHECK(pGetObjSec(&req) == ERROR_NOT_SUPPORTED);

    req.ObjectIndex = NSI_IP_COMPARTMENT_TABLE;
    req.SecurityInformation = SACL_SECURITY_INFORMATION;
    CHECK(pSetObjSec(&req) == ERROR_PRIVILEGE_NOT_HELD);
    CHECK(pGetObjSec(&req) == ERROR_PRIVILEGE_NOT_HELD);

    req.SecurityInformation = 0x100u;
    CHECK(pSetObjSec(&req) == ERROR_INVALID_PARAMETER);
    CHECK(pGetObjSec(&req) == ERROR_INVALID_PARAMETER);

    req.SecurityInformation = PROTECTED_DACL_SECURITY_INFORMATION;
    CHECK(pSetObjSec(&req) == ERROR_INVALID_PARAMETER);

    req.SecurityInformation = 0u;
    CHECK(pGetObjSec(&req) == ERROR_INVALID_PARAMETER);

    /* Null / malformed / no-DACL / truncated SD on Set */
    req.SecurityInformation = DACL_SECURITY_INFORMATION;
    req.SecurityDescriptor = NULL;
    req.SecurityDescriptorLength = 0u;
    CHECK(pSetObjSec(&req) == ERROR_INVALID_PARAMETER);

    BYTE bogus_sd[32];
    memset(bogus_sd, 0xFF, sizeof(bogus_sd));
    req.SecurityDescriptor = bogus_sd;
    req.SecurityDescriptorLength = sizeof(bogus_sd);
    CHECK(pSetObjSec(&req) == ERROR_INVALID_PARAMETER);

    BYTE no_dacl_sd[SECURITY_DESCRIPTOR_MIN_LENGTH];
    CHECK(pInitSD(no_dacl_sd, SECURITY_DESCRIPTOR_REVISION));
    req.SecurityDescriptor = no_dacl_sd;
    req.SecurityDescriptorLength = sizeof(no_dacl_sd);
    CHECK(pSetObjSec(&req) == ERROR_INVALID_SECURITY_DESCR);

    req.SecurityDescriptor = sample_sd;
    req.SecurityDescriptorLength = (DWORD)(sample_len - 4u);
    CHECK(pSetObjSec(&req) == ERROR_INVALID_PARAMETER);

    /* Unprivileged default token fails SetObjectSecurity with ERROR_ACCESS_DENIED */
    req.SecurityDescriptorLength = (DWORD)sample_len;
    CHECK(pSetObjSec(&req) == ERROR_ACCESS_DENIED);

    /* 0x4000-stride [RW | NOACCESS] and [RW | READONLY] guard page checks */
    BYTE *guard = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard != NULL);
    BYTE *page2 = guard + PAGE_STRIDE;
    DWORD old_prot = 0u;
    CHECK(VirtualProtect(page2, PAGE_STRIDE, PAGE_NOACCESS, &old_prot) != 0);

    CHECK(pGetObjSec((G_NSI_OBJECT_SECURITY *)(void *)(page2 - 16u)) == ERROR_NOACCESS);
    CHECK(pSetObjSec((G_NSI_OBJECT_SECURITY *)(void *)(page2 - 16u)) == ERROR_NOACCESS);

    req.ModuleId = (const G_NPI_MODULEID *)(const void *)(page2 - 8u);
    CHECK(pGetObjSec(&req) == ERROR_NOACCESS);
    CHECK(pSetObjSec(&req) == ERROR_NOACCESS);

    req.ModuleId = &mod_ipv4;
    req.SecurityDescriptor = page2;
    req.SecurityDescriptorLength = 256u;
    CHECK(pSetObjSec(&req) == ERROR_NOACCESS);

    CHECK(VirtualProtect(page2, PAGE_STRIDE, PAGE_READONLY, &old_prot) != 0);
    CHECK(pGetObjSec((G_NSI_OBJECT_SECURITY *)(void *)page2) == ERROR_NOACCESS);
    req.SecurityDescriptor = page2;
    req.SecurityDescriptorLength = 512u;
    CHECK(pGetObjSec(&req) == ERROR_NOACCESS);
    CHECK(VirtualFree(guard, 0u, MEM_RELEASE) != 0);

    /* Overlapping Get output buffer and params struct rejected */
    BYTE overlap[256];
    memset(overlap, 0, sizeof(overlap));
    G_NSI_OBJECT_SECURITY *p_ov = (G_NSI_OBJECT_SECURITY *)(void *)overlap;
    p_ov->ModuleId = &mod_ipv4;
    p_ov->ObjectIndex = NSI_IP_COMPARTMENT_TABLE;
    p_ov->SecurityInformation = DACL_SECURITY_INFORMATION;
    p_ov->SecurityDescriptor = overlap + 16u;
    p_ov->SecurityDescriptorLength = sizeof(overlap) - 16u;
    CHECK(pGetObjSec(p_ov) == ERROR_INVALID_PARAMETER);

    /* Positive Get on default SD with odd-aligned params and output buffer + sentinels */
    BYTE raw_params[sizeof(G_NSI_OBJECT_SECURITY) + 2u];
    memset(raw_params, 0xA5, sizeof(raw_params));
    G_NSI_OBJECT_SECURITY probe_val;
    memset(&probe_val, 0, sizeof(probe_val));
    probe_val.ModuleId = &mod_ipv4;
    probe_val.ObjectIndex = NSI_IP_COMPARTMENT_TABLE;
    probe_val.SecurityInformation =
        OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    memcpy(raw_params + 1u, &probe_val, sizeof(probe_val));

    CHECK(pGetObjSec((G_NSI_OBJECT_SECURITY *)(void *)(raw_params + 1u))
          == ERROR_INSUFFICIENT_BUFFER);
    memcpy(&probe_val, raw_params + 1u, sizeof(probe_val));
    DWORD needed = probe_val.SecurityDescriptorLength;
    CHECK(needed >= 40u && needed <= 512u);

    BYTE sd_raw[514];
    memset(sd_raw, 0x5A, sizeof(sd_raw));
    probe_val.SecurityDescriptor = sd_raw + 1u;
    probe_val.SecurityDescriptorLength = needed;
    memcpy(raw_params + 1u, &probe_val, sizeof(probe_val));

    CHECK(pGetObjSec((G_NSI_OBJECT_SECURITY *)(void *)(raw_params + 1u)) == ERROR_SUCCESS);
    CHECK(raw_params[0] == 0xA5 && raw_params[sizeof(raw_params) - 1u] == 0xA5);
    CHECK(sd_raw[0] == 0x5A && sd_raw[needed + 1u] == 0x5A);
    CHECK(pValidSD(sd_raw + 1u) == TRUE);

    /* Default NSI owner is LocalSystem (S-1-5-18) */
    SID_IDENTIFIER_AUTHORITY nt_auth = { { 0, 0, 0, 0, 0, 5 } };
    SID_IDENTIFIER_AUTHORITY world_auth = { { 0, 0, 0, 0, 0, 1 } };
    PSID sid_system = NULL;
    PSID sid_everyone = NULL;
    PSID sid_owner_rights = NULL;
    SID_IDENTIFIER_AUTHORITY creator_auth = { { 0, 0, 0, 0, 0, 3 } };
    CHECK(pAllocSid(&nt_auth, 1, 18u, 0, 0, 0, 0, 0, 0, 0, &sid_system));
    CHECK(pAllocSid(&world_auth, 1, 0u, 0, 0, 0, 0, 0, 0, 0, &sid_everyone));
    CHECK(pAllocSid(&creator_auth, 1, 4u, 0, 0, 0, 0, 0, 0, 0, &sid_owner_rights));

    PSID got_owner = NULL;
    BOOL owner_defaulted = FALSE;
    CHECK(pGetOwner(sd_raw + 1u, &got_owner, &owner_defaulted) == TRUE);
    CHECK(got_owner != NULL && pEqualSid(got_owner, sid_system) == TRUE);

    CHECK(LocalFree(sample_sd) == NULL);

    /* -----------------------------------------------------------------------
     * 2. Positive NsiSetObjectSecurity (absolute & self-relative SDs) +
     *    LIVE DACL enforcement on persistent reads/writes/resets, table queries,
     *    change notifications, self-protection, and per-token impersonation.
     * ----------------------------------------------------------------------- */
    CHECK(seed_nsi_key_sddl(
        pRegCreateW, pRegSetSec, pRegClose, pSddlW, kSubkeyV4Cmpt, L"D:(A;;0xF003F;;;BU)"));
    CHECK(seed_nsi_key_sddl(
        pRegCreateW, pRegSetSec, pRegClose, pSddlW, kSubkeyV4Unicast, L"D:(A;;0xF003F;;;BU)"));

    /* 2a. Set ABSOLUTE SD with SecurityInformation == 0 (defaults to DACL) granting
     *     WRITE_DAC | KEY_READ | KEY_WRITE (0x6001F, WITHOUT DELETE) to Everyone + OW. */
    BYTE abs_sd[SECURITY_DESCRIPTOR_MIN_LENGTH];
    BYTE abs_dacl[128];
    CHECK(pInitSD(abs_sd, SECURITY_DESCRIPTOR_REVISION));
    CHECK(pInitAcl((PACL)abs_dacl, sizeof(abs_dacl), ACL_REVISION));
    CHECK(pAddAllowAce((PACL)abs_dacl, ACL_REVISION, 0x0006001Fu, sid_everyone));
    CHECK(pAddAllowAce((PACL)abs_dacl, ACL_REVISION, 0x0006001Fu, sid_owner_rights));
    CHECK(pSetDacl(abs_sd, TRUE, (PACL)abs_dacl, FALSE));

    G_NSI_OBJECT_SECURITY set_abs;
    memset(&set_abs, 0, sizeof(set_abs));
    set_abs.ModuleId = &mod_ipv4;
    set_abs.ObjectIndex = NSI_IP_COMPARTMENT_TABLE;
    set_abs.SecurityInformation = 0u; /* verified netio.sys default -> DACL */
    set_abs.SecurityDescriptor = abs_sd;
    set_abs.SecurityDescriptorLength = 0u;
    memcpy(raw_params + 1u, &set_abs, sizeof(set_abs));
    DWORD set_rc = pSetObjSec((G_NSI_OBJECT_SECURITY *)(void *)(raw_params + 1u));
    if (set_rc != ERROR_SUCCESS) fprintf(stderr, "absolute NSI descriptor: %lu\n", set_rc);
    CHECK(set_rc == ERROR_SUCCESS);
    CHECK(raw_params[0] == 0xA5 && raw_params[sizeof(raw_params) - 1u] == 0xA5);

    /* Consumer: persistent write NOW succeeds for unprivileged guest! */
    DWORD test_key = 0x7e155201u;
    BYTE rw_in[16];
    BYTE mask_in[16];
    memset(rw_in, 0x3Cu, sizeof(rw_in));
    memset(mask_in, 0xFFu, sizeof(mask_in));
    CHECK(pSetPersist(NSI_SET_CREATE_ONLY, &mod_ipv4, NSI_IP_COMPARTMENT_TABLE,
                      &test_key, 4u, rw_in, mask_in, 16u) == ERROR_SUCCESS);

    BYTE rw_out[16];
    BYTE mask_out[16];
    memset(rw_out, 0, sizeof(rw_out));
    memset(mask_out, 0, sizeof(mask_out));
    CHECK(pGetPersist(&mod_ipv4, NSI_IP_COMPARTMENT_TABLE,
                      &test_key, 4u, rw_out, mask_out, 16u) == ERROR_SUCCESS);
    CHECK(memcmp(rw_out, rw_in, 16u) == 0 && memcmp(mask_out, mask_in, 16u) == 0);

    /* Consumer: NSI_SET_RESET needs DELETE (0x3001F), so it is STILL denied! */
    CHECK(pSetPersist(NSI_SET_RESET, &mod_ipv4, NSI_IP_COMPARTMENT_TABLE,
                      &test_key, 4u, NULL, mask_in, 16u) == ERROR_ACCESS_DENIED);

    /* Grant DELETE too + PROTECTED_DACL -> verify control bit and RESET succeeds! */
    CHECK(apply_sddl(
        pSetObjSec, pSddlW, &mod_ipv4, NSI_IP_COMPARTMENT_TABLE,
        DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
        L"D:(A;;0x7001F;;;WD)(A;;0x7001F;;;OW)", &set_rc));
    CHECK(set_rc == ERROR_SUCCESS);

    BYTE qbuf[512];
    G_NSI_OBJECT_SECURITY qreq;
    memset(&qreq, 0, sizeof(qreq));
    qreq.ModuleId = &mod_ipv4;
    qreq.ObjectIndex = NSI_IP_COMPARTMENT_TABLE;
    qreq.SecurityInformation = DACL_SECURITY_INFORMATION;
    qreq.SecurityDescriptor = qbuf;
    qreq.SecurityDescriptorLength = sizeof(qbuf);
    CHECK(pGetObjSec(&qreq) == ERROR_SUCCESS);
    SECURITY_DESCRIPTOR_CONTROL ctrl = 0;
    DWORD rev = 0;
    CHECK(pGetCtrl(qbuf, &ctrl, &rev) == TRUE && rev == 1u);
    CHECK((ctrl & SE_DACL_PROTECTED) != 0);
    BOOL dacl_present = FALSE, dacl_defaulted = FALSE;
    PACL dacl_ptr = NULL;
    CHECK(pGetDacl(qbuf, &dacl_present, &dacl_ptr, &dacl_defaulted) == TRUE);
    CHECK(dacl_present == TRUE && dacl_ptr != NULL);

    CHECK(pSetPersist(NSI_SET_RESET, &mod_ipv4, NSI_IP_COMPARTMENT_TABLE,
                      &test_key, 4u, NULL, mask_in, 16u) == ERROR_SUCCESS);
    CHECK(pGetPersist(&mod_ipv4, NSI_IP_COMPARTMENT_TABLE,
                      &test_key, 4u, NULL, NULL, 0u) == ERROR_NOT_FOUND);

    /* 2b. Revoke write (keep KEY_READ + WRITE_DAC) -> write denied, read allowed */
    CHECK(apply_sddl(
        pSetObjSec, pSddlW, &mod_ipv4, NSI_IP_COMPARTMENT_TABLE,
        DACL_SECURITY_INFORMATION | UNPROTECTED_DACL_SECURITY_INFORMATION,
        L"D:(A;;0x60019;;;BU)(A;;0x60000;;;OW)", &set_rc));
    CHECK(set_rc == ERROR_SUCCESS);
    CHECK(pSetPersist(NSI_SET_CREATE_OR_SET, &mod_ipv4, NSI_IP_COMPARTMENT_TABLE,
                      &test_key, 4u, rw_in, mask_in, 16u) == ERROR_ACCESS_DENIED);
    DWORD cnt = 0u;
    CHECK(pEnumPersist(1u, &mod_ipv4, NSI_IP_COMPARTMENT_TABLE,
                       NULL, 0u, NULL, NULL, 0u, &cnt) == ERROR_SUCCESS);

    /* 2c. Per-token differentiation: BU is allowed KEY_READ, Anonymous is denied! */
    CHECK(pImpersonateAnon(GetCurrentThread()) == TRUE);
    CHECK(pEnumPersist(1u, &mod_ipv4, NSI_IP_COMPARTMENT_TABLE,
                       NULL, 0u, NULL, NULL, 0u, &cnt) == ERROR_ACCESS_DENIED);
    CHECK(pRevertToSelf() == TRUE);
    CHECK(pEnumPersist(1u, &mod_ipv4, NSI_IP_COMPARTMENT_TABLE,
                       NULL, 0u, NULL, NULL, 0u, &cnt) == ERROR_SUCCESS);

    /* 2d. Deny KEY_READ bits (0x19) to Everyone (overriding ALLOW 0x60019 while keeping
     *     READ_CONTROL | WRITE_DAC 0x60000) -> persistent Get/Enum/Alloc AND
     *     NsiGetParameter fail ERROR_ACCESS_DENIED, while IPv6 stays unaffected! */
    CHECK(apply_sddl(
        pSetObjSec, pSddlW, &mod_ipv4, NSI_IP_COMPARTMENT_TABLE,
        DACL_SECURITY_INFORMATION,
        L"D:(D;;0x19;;;WD)(A;;0x60019;;;WD)(A;;0x60000;;;OW)", &set_rc));
    CHECK(set_rc == ERROR_SUCCESS);

    CHECK(pGetPersist(&mod_ipv4, NSI_IP_COMPARTMENT_TABLE,
                      &test_key, 4u, NULL, NULL, 0u) == ERROR_ACCESS_DENIED);
    cnt = 77u;
    CHECK(pEnumPersist(1u, &mod_ipv4, NSI_IP_COMPARTMENT_TABLE,
                       NULL, 0u, NULL, NULL, 0u, &cnt) == ERROR_ACCESS_DENIED);
    CHECK(cnt == 77u);
    void *k_tbl = NULL;
    CHECK(pAllocPersist(&mod_ipv4, NSI_IP_COMPARTMENT_TABLE,
                        &k_tbl, 4u, NULL, NULL, 0u, &cnt) == ERROR_ACCESS_DENIED);
    CHECK(k_tbl == NULL);

    DWORD cmpt_id = 1u;
    DWORD ttl_out = 0x55AA55AAu;
    CHECK(pGetParam(1u, &mod_ipv4, NSI_IP_COMPARTMENT_TABLE,
                    &cmpt_id, 4u, NSI_PARAM_TYPE_RW, &ttl_out, 4u, 8u) == ERROR_ACCESS_DENIED);
    CHECK(ttl_out == 0x55AA55AAu);

    /* Unrelated IPv6 compartment remains accessible */
    void *v6_k = NULL;
    DWORD v6_cnt = 99u;
    CHECK(pAllocPersist(&mod_ipv6, NSI_IP_COMPARTMENT_TABLE,
                        &v6_k, 4u, NULL, NULL, 0u, &v6_cnt) == ERROR_SUCCESS);
    pFreePersist(v6_k, NULL, NULL);

    /* 2e. Notification consumer (notify.rs): deny KEY_READ bits (0x19) on IPv4 Unicast ->
     *     NsiRequestChangeNotification fails ERROR_ACCESS_DENIED, restores cleanly! */
    CHECK(apply_sddl(
        pSetObjSec, pSddlW, &mod_ipv4, NSI_IP_UNICAST_TABLE,
        DACL_SECURITY_INFORMATION,
        L"D:(D;;0x19;;;WD)(A;;0x60019;;;WD)(A;;0x60000;;;OW)", &set_rc));
    CHECK(set_rc == ERROR_SUCCESS);

    OVERLAPPED ov;
    memset(&ov, 0, sizeof(ov));
    ov.Internal = 0x12345678u;
    HANDLE h_notif = (HANDLE)(uintptr_t)0xCAFEBABEu;
    CHECK(pReqNotify(0u, &mod_ipv4, NSI_IP_UNICAST_TABLE, &ov, &h_notif) == ERROR_ACCESS_DENIED);
    CHECK(ov.Internal == 0x12345678u);
    CHECK(h_notif == (HANDLE)(uintptr_t)0xCAFEBABEu);

    CHECK(apply_sddl(
        pSetObjSec, pSddlW, &mod_ipv4, NSI_IP_UNICAST_TABLE,
        DACL_SECURITY_INFORMATION,
        L"D:(A;;0x60019;;;WD)(A;;0x60019;;;OW)", &set_rc));
    CHECK(set_rc == ERROR_SUCCESS);
    memset(&ov, 0, sizeof(ov));
    h_notif = NULL;
    CHECK(pReqNotify(0u, &mod_ipv4, NSI_IP_UNICAST_TABLE, &ov, &h_notif) == ERROR_IO_PENDING);
    CHECK(h_notif != NULL);
    CHECK(pCancelNotify(&ov) == ERROR_SUCCESS);

    /* 2f. Self-protection: revoke WRITE_DAC via OW -> subsequent SetObjectSecurity denied,
     *     while GetObjectSecurity still succeeds (READ_CONTROL kept). */
    CHECK(apply_sddl(
        pSetObjSec, pSddlW, &mod_ipv4, NSI_IP_COMPARTMENT_TABLE,
        DACL_SECURITY_INFORMATION,
        L"D:(A;;0x20000;;;OW)", &set_rc));
    CHECK(set_rc == ERROR_SUCCESS);

    CHECK(apply_sddl(
        pSetObjSec, pSddlW, &mod_ipv4, NSI_IP_COMPARTMENT_TABLE,
        DACL_SECURITY_INFORMATION,
        L"D:(A;;0x60019;;;WD)", &set_rc));
    CHECK(set_rc == ERROR_ACCESS_DENIED);

    qreq.SecurityDescriptorLength = sizeof(qbuf);
    CHECK(pGetObjSec(&qreq) == ERROR_SUCCESS);

    /* Cleanup temporary registry keys and verify default SD is restored. */
    HKEY h_clean = NULL;
    if (pRegCreateW(HKEY_LOCAL_MACHINE, kSubkeyV4Cmpt, 0u, NULL, 0u, KEY_WRITE, NULL, &h_clean, NULL)
        == ERROR_SUCCESS && h_clean != NULL) {
        pRegDeleteValueW(h_clean, kValTestKey);
        pRegClose(h_clean);
    }
    CHECK(pRegDeleteKeyW(HKEY_LOCAL_MACHINE, kSubkeyV4Cmpt) == ERROR_SUCCESS);
    CHECK(pRegDeleteKeyW(HKEY_LOCAL_MACHINE, kSubkeyV4Unicast) == ERROR_SUCCESS);

    /* After deleting backing keys, default SD is active again: reads work, Set denied. */
    CHECK(pGetParam(1u, &mod_ipv4, NSI_IP_COMPARTMENT_TABLE,
                    &cmpt_id, 4u, NSI_PARAM_TYPE_RW, &ttl_out, 4u, 8u) == ERROR_SUCCESS);
    CHECK(apply_sddl(
        pSetObjSec, pSddlW, &mod_ipv4, NSI_IP_COMPARTMENT_TABLE,
        DACL_SECURITY_INFORMATION,
        L"D:(A;;0x60019;;;WD)", &set_rc));
    CHECK(set_rc == ERROR_ACCESS_DENIED);

    pFreeSid(sid_system);
    pFreeSid(sid_everyone);
    pFreeSid(sid_owner_rights);
    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(nsi));
    puts("PASS zero_nsi215");
    return 0;
}
