/* Dynamic Win64 guest test for verified Windows x64 nsi.dll / netio.sys
 * change notification exports replacing Wine 12 stub exceptions
 * (crates/win32-rt/src/misc/nsi/change137.rs):
 *   - NsiRegisterChangeNotification (nsi.dll ord #17, RVA 0x3010; netio.sys RVA 0x23780)
 *   - NsiRegisterChangeNotificationEx (nsi.dll ord #18, RVA 0x1eb0, 0x48B struct)
 *   - NsiDeregisterChangeNotification (nsi.dll ord #4, RVA 0x2e60; netio.sys RVA 0x43d80)
 *   - NsiDeregisterChangeNotificationEx (nsi.dll ord #5, RVA 0x1e60, 0x28B struct)
 *
 * Performs direct candidate probes first, validates ABI struct layouts, negative
 * parameters, 0x4000-stride guard/read-only pages, odd-aligned structs and output
 * slots with sentinel bytes, synchronous InitialNotification delivery, self-deregister
 * callback re-entry, handle/module/table scoping, and live guest IP/route/neighbor
 * mutation delivery when permitted by the effective guest token.
 */
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#ifndef ERROR_NOT_FOUND
#define ERROR_NOT_FOUND 1168u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS 998u
#endif
#ifndef ERROR_NO_SYSTEM_RESOURCES
#define ERROR_NO_SYSTEM_RESOURCES 1450u
#endif

#define PAGE_STRIDE 0x4000u

#define MIT_GUID 1u

#define NSI_NDIS_IFINFO_TABLE     0u
#define NSI_NDIS_INDEX_LUID_TABLE 2u
#define NSI_IP_COMPARTMENT_TABLE  2u
#define NSI_IP_ICMPSTATS_TABLE    3u
#define NSI_IP_INTERFACE_TABLE    7u
#define NSI_IP_UNICAST_TABLE      10u
#define NSI_IP_NEIGHBOUR_TABLE    11u
#define NSI_IP_FORWARD_TABLE      16u
#define NSI_TCP_ALL_TABLE         3u

#define NSI_PARAMETER_NOTIFICATION 0u
#define NSI_ADD_INSTANCE           1u
#define NSI_DELETE_INSTANCE        2u
#define NSI_INITIAL_NOTIFICATION   3u

#define NSI_STORE_ACTIVE      1u
#define NSI_SET_CREATE_ONLY   1u
#define NSI_SET_DELETE        3u

#define NSI_COMPARTMENT_SCOPE_ALL 0xFFFFFFFFu

typedef struct {
    WORD  Length;
    WORD  Pad;
    DWORD Type;
    GUID  Guid;
} G_NPI_MODULEID;

typedef struct {
    void  *KeyStruct;
    DWORD  KeyStructLength;
    DWORD  Pad;
} G_NSI_KEYSTRUCT_DESC;

typedef struct {
    DWORD  ParamType;
    DWORD  Pad;
    void  *Param;
    DWORD  ParamLength;
    DWORD  ParamOffset;
} G_NSI_SINGLE_PARAM_DESC;

typedef struct {
    DWORD                 ModuleHandle;
    DWORD                 Pad0;
    const G_NPI_MODULEID *ModuleId;
    DWORD                 ObjectIndex;
    DWORD                 Pad1;
    void                 *Callback;
    BYTE                  InitialNotification;
    BYTE                  Pad2[7];
    void                 *CallerContext;
    DWORD                 CompartmentScope;
    DWORD                 CompartmentId;
    DWORD                 Flags;
    DWORD                 Pad3;
    HANDLE               *NotificationHandle;
} G_NSI_REG_EX;

typedef struct {
    DWORD                 ModuleHandle;
    DWORD                 Pad0;
    const G_NPI_MODULEID *ModuleId;
    DWORD                 ObjectIndex;
    DWORD                 Pad1;
    HANDLE                NotificationHandle;
    DWORD                 Flags;
    DWORD                 Pad2;
} G_NSI_DEREG_EX;

typedef struct {
    ULONGLONG Luid;
    BYTE      Addr[4];
    DWORD     Pad;
} G_NSI_IPV4_UNICAST_KEY;

typedef struct {
    ULONGLONG Luid;
    ULONGLONG Luid2;
    BYTE      Addr[4];
    DWORD     Pad;
} G_NSI_IPV4_NEIGHBOUR_KEY;

typedef struct {
    DWORD     Unk;
    BYTE      Prefix[4];
    BYTE      PrefixLen;
    BYTE      Unk2[3];
    DWORD     Unk3[3];
    ULONGLONG Luid;
    ULONGLONG Luid2;
    BYTE      NextHop[4];
    DWORD     Pad;
} G_NSI_IPV4_FORWARD_KEY;

typedef struct {
    DWORD SitePrefixLen;
    DWORD ValidLifetime;
    DWORD PreferredLifetime;
    DWORD Metric;
    DWORD Protocol;
    BYTE  Loopback;
    BYTE  Autoconf;
    BYTE  Publish;
    BYTE  Immortal;
    BYTE  Unk[4];
    DWORD Unk2;
} G_NSI_IP_FORWARD_RW;

typedef struct {
    DWORD dwForwardDest;
    DWORD dwForwardMask;
    DWORD dwForwardPolicy;
    DWORD dwForwardNextHop;
    DWORD dwForwardIfIndex;
    DWORD dwForwardType;
    DWORD dwForwardProto;
    DWORD dwForwardAge;
    DWORD dwForwardNextHopAS;
    DWORD dwForwardMetric1;
    DWORD dwForwardMetric2;
    DWORD dwForwardMetric3;
    DWORD dwForwardMetric4;
    DWORD dwForwardMetric5;
} G_MIB_IPFORWARDROW;

typedef struct {
    DWORD dwIndex;
    DWORD dwPhysAddrLen;
    BYTE  bPhysAddr[8];
    DWORD dwAddr;
    DWORD dwType;
} G_MIB_IPNETROW;

_Static_assert(sizeof(G_NPI_MODULEID) == 24, "NPI_MODULEID size");
_Static_assert(sizeof(G_NSI_KEYSTRUCT_DESC) == 16, "NSI_KEYSTRUCT_DESC size");
_Static_assert(offsetof(G_NSI_KEYSTRUCT_DESC, KeyStructLength) == 8, "KeyStructLength offset");
_Static_assert(sizeof(G_NSI_SINGLE_PARAM_DESC) == 24, "NSI_SINGLE_PARAM_DESC size");
_Static_assert(offsetof(G_NSI_SINGLE_PARAM_DESC, Param) == 8, "Param offset");
_Static_assert(offsetof(G_NSI_SINGLE_PARAM_DESC, ParamLength) == 16, "ParamLength offset");
_Static_assert(offsetof(G_NSI_SINGLE_PARAM_DESC, ParamOffset) == 20, "ParamOffset offset");
_Static_assert(sizeof(G_NSI_REG_EX) == 0x48, "NsiRegisterChangeNotificationEx size");
_Static_assert(offsetof(G_NSI_REG_EX, ModuleId) == 0x08, "RegEx.ModuleId offset");
_Static_assert(offsetof(G_NSI_REG_EX, ObjectIndex) == 0x10, "RegEx.ObjectIndex offset");
_Static_assert(offsetof(G_NSI_REG_EX, Callback) == 0x18, "RegEx.Callback offset");
_Static_assert(offsetof(G_NSI_REG_EX, InitialNotification) == 0x20, "RegEx.InitialNotification offset");
_Static_assert(offsetof(G_NSI_REG_EX, CallerContext) == 0x28, "RegEx.CallerContext offset");
_Static_assert(offsetof(G_NSI_REG_EX, CompartmentScope) == 0x30, "RegEx.CompartmentScope offset");
_Static_assert(offsetof(G_NSI_REG_EX, CompartmentId) == 0x34, "RegEx.CompartmentId offset");
_Static_assert(offsetof(G_NSI_REG_EX, NotificationHandle) == 0x40, "RegEx.NotificationHandle offset");
_Static_assert(sizeof(G_NSI_DEREG_EX) == 0x28, "NsiDeregisterChangeNotificationEx size");
_Static_assert(offsetof(G_NSI_DEREG_EX, ModuleId) == 0x08, "DeregEx.ModuleId offset");
_Static_assert(offsetof(G_NSI_DEREG_EX, ObjectIndex) == 0x10, "DeregEx.ObjectIndex offset");
_Static_assert(offsetof(G_NSI_DEREG_EX, NotificationHandle) == 0x18, "DeregEx.NotificationHandle offset");
_Static_assert(sizeof(G_NSI_IPV4_UNICAST_KEY) == 16, "NsiIpv4UnicastKey size");
_Static_assert(sizeof(G_NSI_IPV4_NEIGHBOUR_KEY) == 24, "NsiIpv4NeighbourKey size");
_Static_assert(sizeof(G_NSI_IPV4_FORWARD_KEY) == 48, "NsiIpv4ForwardKey size");
_Static_assert(sizeof(G_NSI_IP_FORWARD_RW) == 32, "NsiIpForwardRw size");
_Static_assert(sizeof(G_MIB_IPFORWARDROW) == 56, "MIB_IPFORWARDROW size");
_Static_assert(sizeof(G_MIB_IPNETROW) == 24, "MIB_IPNETROW size");

typedef VOID (WINAPI *nsi_change_cb_fn)(
    void *, const G_NSI_KEYSTRUCT_DESC *, const G_NSI_SINGLE_PARAM_DESC *, DWORD);

typedef DWORD (WINAPI *nsi_reg_fn)(
    const G_NPI_MODULEID *, DWORD, nsi_change_cb_fn, BYTE, void *, HANDLE *);
typedef DWORD (WINAPI *nsi_reg_ex_fn)(G_NSI_REG_EX *);
typedef DWORD (WINAPI *nsi_dereg_fn)(const G_NPI_MODULEID *, DWORD, HANDLE);
typedef DWORD (WINAPI *nsi_dereg_ex_fn)(G_NSI_DEREG_EX *);
typedef DWORD (WINAPI *nsi_set_all_fn)(
    DWORD, DWORD, const G_NPI_MODULEID *, DWORD, const void *, DWORD, const void *, DWORD);

typedef DWORD (WINAPI *get_best_if_fn)(DWORD, DWORD *);
typedef DWORD (WINAPI *idx_to_luid_fn)(DWORD, ULONGLONG *);
typedef DWORD (WINAPI *add_ip_fn)(DWORD, DWORD, DWORD, DWORD *, DWORD *);
typedef DWORD (WINAPI *del_ip_fn)(DWORD);
typedef DWORD (WINAPI *fwd_row_fn)(const G_MIB_IPFORWARDROW *);
typedef DWORD (WINAPI *net_row_fn)(const G_MIB_IPNETROW *);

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

typedef struct {
    DWORD   magic;
    DWORD   calls;
    DWORD   last_notif;
    DWORD   last_key_len;
    DWORD   last_param_len;
    DWORD   last_param_off;
    BYTE    last_key[80];
    HANDLE *handle_slot;
    int     handle_was_published;
} RecState;

static VOID WINAPI record_cb(
    void *ctx,
    const G_NSI_KEYSTRUCT_DESC *key_desc,
    const G_NSI_SINGLE_PARAM_DESC *param_desc,
    DWORD notif
) {
    RecState *r = (RecState *)ctx;
    if (r == NULL || r->magic != 0xC137BEEFu) {
        return;
    }
    r->calls++;
    r->last_notif = notif;
    if (r->handle_slot != NULL && *r->handle_slot != NULL) {
        r->handle_was_published = 1;
    }
    if (key_desc != NULL) {
        r->last_key_len = key_desc->KeyStructLength;
        if (key_desc->KeyStruct != NULL && key_desc->KeyStructLength > 0 &&
            key_desc->KeyStructLength <= sizeof(r->last_key)) {
            memcpy(r->last_key, key_desc->KeyStruct, key_desc->KeyStructLength);
        }
    }
    if (param_desc != NULL) {
        r->last_param_len = param_desc->ParamLength;
        r->last_param_off = param_desc->ParamOffset;
    }
}

typedef struct {
    nsi_dereg_fn          dereg;
    const G_NPI_MODULEID *module;
    DWORD                 table;
    HANDLE               *handle_slot;
    DWORD                 calls;
    DWORD                 dereg_rc;
} SelfDeregState;

static VOID WINAPI self_dereg_cb(
    void *ctx,
    const G_NSI_KEYSTRUCT_DESC *key_desc,
    const G_NSI_SINGLE_PARAM_DESC *param_desc,
    DWORD notif
) {
    (void)key_desc;
    (void)param_desc;
    SelfDeregState *s = (SelfDeregState *)ctx;
    s->calls++;
    if (notif == NSI_INITIAL_NOTIFICATION && s->handle_slot != NULL) {
        HANDLE h = NULL;
        memcpy(&h, s->handle_slot, sizeof(h));
        s->dereg_rc = s->dereg(s->module, s->table, h);
    }
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE nsi = LoadLibraryW(L"nsi.dll");
    CHECK(k32 != NULL && nsi != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(nsi));

    /* FIRST PROBE: resolve and directly invoke all 4 candidate exports immediately
     * so any remaining Wine exception thunk fails right away. */
    GET(nsi, nsi_reg_fn, pReg, NsiRegisterChangeNotification);
    GET(nsi, nsi_reg_ex_fn, pRegEx, NsiRegisterChangeNotificationEx);
    GET(nsi, nsi_dereg_fn, pDereg, NsiDeregisterChangeNotification);
    GET(nsi, nsi_dereg_ex_fn, pDeregEx, NsiDeregisterChangeNotificationEx);

    CHECK(pRegEx(NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pDeregEx(NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pReg(NULL, NSI_IP_UNICAST_TABLE, record_cb, 0, NULL, NULL) == ERROR_INVALID_PARAMETER);
    CHECK(pDereg(NULL, NSI_IP_UNICAST_TABLE, NULL) == ERROR_INVALID_PARAMETER);

    /* The historical NsiObjectSecurity thunk stays distinct from the retail setter. */
    FARPROC pObjSec = GetProcAddress(nsi, "NsiObjectSecurity");
    FARPROC pSetObjSec = GetProcAddress(nsi, "NsiSetObjectSecurity");
    CHECK(pObjSec != NULL && pSetObjSec != NULL && pObjSec != pSetObjSec);
    CHECK((void *)pObjSec != (void *)pReg && (void *)pSetObjSec != (void *)pDereg);

    G_NPI_MODULEID mod_ipv4 = make_ms_module(0x00u);
    G_NPI_MODULEID mod_ipv6 = make_ms_module(0x01u);
    G_NPI_MODULEID mod_tcp  = make_ms_module(0x03u);
    G_NPI_MODULEID mod_ndis = make_ms_module(0x11u);
    G_NPI_MODULEID mod_bad  = make_ms_module(0x77u);
    G_NPI_MODULEID mod_bad_len = mod_ipv4;
    mod_bad_len.Length = 8u;

    RecState rec;
    memset(&rec, 0, sizeof(rec));
    rec.magic = 0xC137BEEFu;

    /* -----------------------------------------------------------------------
     * 1. Negative parameter, module/table, compartment, and overlap checks
     * ----------------------------------------------------------------------- */
    HANDLE h_out = (HANDLE)(uintptr_t)0x1234u;
    CHECK(pReg(&mod_ipv4, NSI_IP_UNICAST_TABLE, NULL, 0, &rec, &h_out)
          == ERROR_INVALID_PARAMETER);
    CHECK(h_out == NULL); /* output handle slot zeroed on failure */

    CHECK(pReg(&mod_ipv4, NSI_IP_UNICAST_TABLE, record_cb, 0, &rec, NULL)
          == ERROR_INVALID_PARAMETER);
    CHECK(pReg(&mod_bad_len, NSI_IP_UNICAST_TABLE, record_cb, 0, &rec, &h_out)
          == ERROR_INVALID_PARAMETER);
    CHECK(pReg(&mod_bad, NSI_IP_UNICAST_TABLE, record_cb, 0, &rec, &h_out)
          == ERROR_NOT_SUPPORTED);
    CHECK(pReg(&mod_ipv4, NSI_IP_ICMPSTATS_TABLE, record_cb, 0, &rec, &h_out)
          == ERROR_NOT_SUPPORTED);
    CHECK(pReg(&mod_ndis, NSI_NDIS_INDEX_LUID_TABLE, record_cb, 0, &rec, &h_out)
          == ERROR_NOT_SUPPORTED);
    CHECK(pReg(&mod_tcp, NSI_TCP_ALL_TABLE, record_cb, 0, &rec, &h_out)
          == ERROR_NOT_SUPPORTED);

    G_NSI_REG_EX ex;
    memset(&ex, 0, sizeof(ex));
    ex.ModuleHandle = 1u;
    ex.ModuleId = &mod_ipv4;
    ex.ObjectIndex = NSI_IP_UNICAST_TABLE;
    ex.Callback = (void *)record_cb;
    ex.CallerContext = &rec;
    ex.NotificationHandle = &h_out;
    CHECK(pRegEx(&ex) == ERROR_NOT_SUPPORTED);

    ex.ModuleHandle = 0u;
    ex.CompartmentScope = 77u;
    CHECK(pRegEx(&ex) == ERROR_INVALID_PARAMETER);

    ex.CompartmentScope = 1u;
    ex.CompartmentId = 77u;
    CHECK(pRegEx(&ex) == ERROR_NOT_FOUND);

    /* Output handle overlapping params struct is rejected */
    ex.CompartmentId = 1u;
    ex.NotificationHandle = (HANDLE *)(void *)&ex;
    CHECK(pRegEx(&ex) == ERROR_INVALID_PARAMETER);

    /* -----------------------------------------------------------------------
     * 2. Guard-page (0x4000 ARM64 stride) and PAGE_READONLY checks
     * ----------------------------------------------------------------------- */
    BYTE *guard_region = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard_region != NULL);
    BYTE *second_page = guard_region + PAGE_STRIDE;
    DWORD old_prot = 0;
    CHECK(VirtualProtect(second_page, PAGE_STRIDE, PAGE_NOACCESS, &old_prot) != 0);

    CHECK(pRegEx((G_NSI_REG_EX *)(void *)(second_page - 16u)) == ERROR_NOACCESS);
    CHECK(pDeregEx((G_NSI_DEREG_EX *)(void *)(second_page - 8u)) == ERROR_NOACCESS);
    CHECK(pReg((const G_NPI_MODULEID *)(const void *)(second_page - 8u),
               NSI_IP_UNICAST_TABLE, record_cb, 0, &rec, &h_out) == ERROR_NOACCESS);
    CHECK(pReg(&mod_ipv4, NSI_IP_UNICAST_TABLE,
               (nsi_change_cb_fn)(void *)second_page, 0, &rec, &h_out) == ERROR_NOACCESS);
    CHECK(pReg(&mod_ipv4, NSI_IP_UNICAST_TABLE,
               record_cb, 0, &rec, (HANDLE *)(void *)(second_page - 4u)) == ERROR_NOACCESS);

    CHECK(VirtualProtect(second_page, PAGE_STRIDE, PAGE_READONLY, &old_prot) != 0);
    CHECK(pReg(&mod_ipv4, NSI_IP_UNICAST_TABLE,
               record_cb, 0, &rec, (HANDLE *)(void *)second_page) == ERROR_NOACCESS);
    CHECK(VirtualFree(guard_region, 0, MEM_RELEASE) != 0);

    /* -----------------------------------------------------------------------
     * 3. Positive InitialNotification=TRUE, handle visibility, forged handle & scoping
     * ----------------------------------------------------------------------- */
    HANDLE h_init = NULL;
    memset(&rec, 0, sizeof(rec));
    rec.magic = 0xC137BEEFu;
    rec.handle_slot = &h_init;

    CHECK(pReg(&mod_ipv4, NSI_IP_UNICAST_TABLE, record_cb, 1u, &rec, &h_init) == ERROR_SUCCESS);
    CHECK(h_init != NULL);
    CHECK(rec.calls == 1u);
    CHECK(rec.last_notif == NSI_INITIAL_NOTIFICATION);
    CHECK(rec.last_key_len == 0u);
    CHECK(rec.last_param_len == 0u);
    CHECK(rec.handle_was_published == 1);

    /* Forged Win32 Event handle & mismatched module/table must fail without removing h_init */
    HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(ev != NULL);
    CHECK(pDereg(&mod_ipv4, NSI_IP_UNICAST_TABLE, ev) == ERROR_INVALID_PARAMETER);
    CHECK(CloseHandle(ev) != 0);
    CHECK(pDereg(&mod_ipv6, NSI_IP_UNICAST_TABLE, h_init) == ERROR_INVALID_PARAMETER);
    CHECK(pDereg(&mod_ipv4, NSI_IP_FORWARD_TABLE, h_init) == ERROR_INVALID_PARAMETER);
    CHECK(pDereg(&mod_ipv4, NSI_IP_UNICAST_TABLE, h_init) == ERROR_SUCCESS);
    CHECK(pDereg(&mod_ipv4, NSI_IP_UNICAST_TABLE, h_init) == ERROR_INVALID_PARAMETER);

    /* -----------------------------------------------------------------------
     * 4. Odd-aligned Ex structs, odd-aligned module/handle slots, sentinel preservation
     * ----------------------------------------------------------------------- */
    BYTE raw_mod[sizeof(G_NPI_MODULEID) + 2u];
    BYTE raw_handle[sizeof(HANDLE) + 2u];
    BYTE raw_reg[sizeof(G_NSI_REG_EX) + 2u];
    BYTE raw_dereg[sizeof(G_NSI_DEREG_EX) + 2u];
    memset(raw_mod, 0xA5, sizeof(raw_mod));
    memset(raw_handle, 0x5A, sizeof(raw_handle));
    memset(raw_reg, 0xCC, sizeof(raw_reg));
    memset(raw_dereg, 0x33, sizeof(raw_dereg));
    memcpy(raw_mod + 1u, &mod_ipv4, sizeof(mod_ipv4));

    G_NSI_REG_EX reg_val;
    memset(&reg_val, 0, sizeof(reg_val));
    reg_val.ModuleId = (const G_NPI_MODULEID *)(const void *)(raw_mod + 1u);
    reg_val.ObjectIndex = NSI_IP_FORWARD_TABLE;
    reg_val.Callback = (void *)record_cb;
    reg_val.InitialNotification = 0u;
    reg_val.CallerContext = &rec;
    reg_val.CompartmentScope = NSI_COMPARTMENT_SCOPE_ALL;
    reg_val.NotificationHandle = (HANDLE *)(void *)(raw_handle + 1u);
    memcpy(raw_reg + 1u, &reg_val, sizeof(reg_val));

    rec.calls = 0u;
    CHECK(pRegEx((G_NSI_REG_EX *)(void *)(raw_reg + 1u)) == ERROR_SUCCESS);
    CHECK(raw_mod[0] == 0xA5 && raw_mod[sizeof(raw_mod) - 1u] == 0xA5);
    CHECK(raw_handle[0] == 0x5A && raw_handle[sizeof(raw_handle) - 1u] == 0x5A);
    CHECK(raw_reg[0] == 0xCC && raw_reg[sizeof(raw_reg) - 1u] == 0xCC);
    CHECK(rec.calls == 0u);

    HANDLE odd_h = NULL;
    memcpy(&odd_h, raw_handle + 1u, sizeof(odd_h));
    CHECK(odd_h != NULL);

    G_NSI_DEREG_EX dereg_val;
    memset(&dereg_val, 0, sizeof(dereg_val));
    dereg_val.ModuleId = (const G_NPI_MODULEID *)(const void *)(raw_mod + 1u);
    dereg_val.ObjectIndex = NSI_IP_FORWARD_TABLE;
    dereg_val.NotificationHandle = odd_h;
    memcpy(raw_dereg + 1u, &dereg_val, sizeof(dereg_val));

    CHECK(pDeregEx((G_NSI_DEREG_EX *)(void *)(raw_dereg + 1u)) == ERROR_SUCCESS);
    CHECK(raw_dereg[0] == 0x33 && raw_dereg[sizeof(raw_dereg) - 1u] == 0x33);
    CHECK(pDeregEx((G_NSI_DEREG_EX *)(void *)(raw_dereg + 1u)) == ERROR_INVALID_PARAMETER);

    /* -----------------------------------------------------------------------
     * 5. Callback re-entry: self-deregister inside synchronous InitialNotification
     * ----------------------------------------------------------------------- */
    HANDLE h_self = NULL;
    SelfDeregState sd;
    memset(&sd, 0, sizeof(sd));
    sd.dereg = pDereg;
    sd.module = &mod_ipv4;
    sd.table = NSI_IP_NEIGHBOUR_TABLE;
    sd.handle_slot = &h_self;
    sd.dereg_rc = 999u;

    CHECK(pReg(&mod_ipv4, NSI_IP_NEIGHBOUR_TABLE, self_dereg_cb, 1u, &sd, &h_self)
          == ERROR_SUCCESS);
    CHECK(sd.calls == 1u);
    CHECK(sd.dereg_rc == ERROR_SUCCESS);
    CHECK(pDereg(&mod_ipv4, NSI_IP_NEIGHBOUR_TABLE, h_self) == ERROR_INVALID_PARAMETER);

    /* -----------------------------------------------------------------------
     * 6. Live guest IP / route / neighbor mutation interop via iphlpapi & nsi
     * ----------------------------------------------------------------------- */
    HMODULE ip = LoadLibraryW(L"iphlpapi.dll");
    CHECK(ip != NULL && is_port_builtin(ip));
    GET(ip, get_best_if_fn, pGetBestIf, GetBestInterface);
    GET(ip, idx_to_luid_fn, pIdxToLuid, ConvertInterfaceIndexToLuid);
    GET(ip, add_ip_fn, pAddIp, AddIPAddress);
    GET(ip, del_ip_fn, pDelIp, DeleteIPAddress);
    GET(ip, fwd_row_fn, pCreateFwd, CreateIpForwardEntry);
    GET(ip, fwd_row_fn, pSetFwd, SetIpForwardEntry);
    GET(ip, fwd_row_fn, pDelFwd, DeleteIpForwardEntry);
    GET(ip, net_row_fn, pCreateNet, CreateIpNetEntry);
    GET(ip, net_row_fn, pSetNet, SetIpNetEntry);
    GET(ip, net_row_fn, pDelNet, DeleteIpNetEntry);
    GET(nsi, nsi_set_all_fn, pNsiSetAll, NsiSetAllParameters);

    DWORD lo_idx = 0;
    ULONGLONG lo_luid = 0;
    CHECK(pGetBestIf(0x0100007Fu, &lo_idx) == ERROR_SUCCESS && lo_idx != 0u);
    CHECK(pIdxToLuid(lo_idx, &lo_luid) == ERROR_SUCCESS && lo_luid != 0u);

    /* 6a. IPv4 unicast mutation via AddIPAddress / DeleteIPAddress */
    RecState u_rec;
    memset(&u_rec, 0, sizeof(u_rec));
    u_rec.magic = 0xC137BEEFu;
    HANDLE h_u = NULL;
    CHECK(pReg(&mod_ipv4, NSI_IP_UNICAST_TABLE, record_cb, 0u, &u_rec, &h_u) == ERROR_SUCCESS);

    DWORD nte_ctx = 0, nte_inst = 0;
    DWORD add_rc = pAddIp(0x0189007Fu, 0x00FFFFFFu, lo_idx, &nte_ctx, &nte_inst); /* 127.0.137.1 */
    CHECK(add_rc == ERROR_SUCCESS || add_rc == ERROR_ACCESS_DENIED || add_rc == ERROR_INVALID_HANDLE);
    if (add_rc == ERROR_SUCCESS) {
        CHECK(u_rec.calls == 1u && u_rec.last_notif == NSI_ADD_INSTANCE);
        CHECK(u_rec.last_key_len == sizeof(G_NSI_IPV4_UNICAST_KEY));
        G_NSI_IPV4_UNICAST_KEY uk;
        memcpy(&uk, u_rec.last_key, sizeof(uk));
        CHECK(uk.Luid == lo_luid && uk.Addr[0] == 127 && uk.Addr[2] == 137 && uk.Addr[3] == 1);

        CHECK(pDelIp(nte_ctx) == ERROR_SUCCESS);
        CHECK(u_rec.calls == 2u && u_rec.last_notif == NSI_DELETE_INSTANCE);
    } else {
        CHECK(u_rec.calls == 0u);
    }
    CHECK(pDereg(&mod_ipv4, NSI_IP_UNICAST_TABLE, h_u) == ERROR_SUCCESS);

    /* 6b. IPv4 route mutation via Create/Set/DeleteIpForwardEntry & NsiSetAllParameters */
    RecState r_rec;
    memset(&r_rec, 0, sizeof(r_rec));
    r_rec.magic = 0xC137BEEFu;
    HANDLE h_r = NULL;
    CHECK(pReg(&mod_ipv4, NSI_IP_FORWARD_TABLE, record_cb, 0u, &r_rec, &h_r) == ERROR_SUCCESS);

    G_NSI_IPV4_FORWARD_KEY rkey;
    memset(&rkey, 0, sizeof(rkey));
    rkey.Prefix[0] = 203; rkey.Prefix[1] = 0; rkey.Prefix[2] = 113; rkey.Prefix[3] = 0;
    rkey.PrefixLen = 24;
    rkey.Luid = lo_luid;
    rkey.Luid2 = lo_luid;
    G_NSI_IP_FORWARD_RW rrw;
    memset(&rrw, 0, sizeof(rrw));
    rrw.Metric = 42u;
    rrw.Protocol = 3u;
    DWORD r_rc = pNsiSetAll(NSI_STORE_ACTIVE, NSI_SET_CREATE_ONLY, &mod_ipv4,
                            NSI_IP_FORWARD_TABLE, &rkey, sizeof(rkey), &rrw, sizeof(rrw));
    CHECK(r_rc == ERROR_SUCCESS || r_rc == ERROR_ACCESS_DENIED);
    if (r_rc == ERROR_SUCCESS) {
        CHECK(r_rec.calls == 1u && r_rec.last_notif == NSI_ADD_INSTANCE);
        CHECK(r_rec.last_key_len == sizeof(G_NSI_IPV4_FORWARD_KEY));
        G_NSI_IPV4_FORWARD_KEY got_rk;
        memcpy(&got_rk, r_rec.last_key, sizeof(got_rk));
        CHECK(got_rk.Luid == lo_luid && got_rk.Prefix[0] == 203 && got_rk.PrefixLen == 24);

        CHECK(pNsiSetAll(NSI_STORE_ACTIVE, NSI_SET_DELETE, &mod_ipv4,
                         NSI_IP_FORWARD_TABLE, &rkey, sizeof(rkey), NULL, 0) == ERROR_SUCCESS);
        CHECK(r_rec.calls == 2u && r_rec.last_notif == NSI_DELETE_INSTANCE);
    } else {
        CHECK(r_rec.calls == 0u);
    }

    G_MIB_IPFORWARDROW frow;
    memset(&frow, 0, sizeof(frow));
    frow.dwForwardDest = 0x006433C6u; /* 198.51.100.0 */
    frow.dwForwardMask = 0x00FFFFFFu; /* 255.255.255.0 */
    frow.dwForwardIfIndex = lo_idx;
    frow.dwForwardType = 3u;  /* MIB_IPROUTE_TYPE_DIRECT */
    frow.dwForwardProto = 3u; /* MIB_IPROUTE_PROTO_NETMGMT */
    frow.dwForwardMetric1 = 500u;
    DWORD before_r_calls = r_rec.calls;
    DWORD f_rc = pCreateFwd(&frow);
    CHECK(f_rc == ERROR_SUCCESS || f_rc == ERROR_ACCESS_DENIED);
    if (f_rc == ERROR_SUCCESS) {
        CHECK(r_rec.calls == before_r_calls + 1u && r_rec.last_notif == NSI_ADD_INSTANCE);
        frow.dwForwardMetric1 = 510u;
        CHECK(pSetFwd(&frow) == ERROR_SUCCESS);
        CHECK(r_rec.calls == before_r_calls + 2u && r_rec.last_notif == NSI_PARAMETER_NOTIFICATION);
        CHECK(pDelFwd(&frow) == ERROR_SUCCESS);
        CHECK(r_rec.calls == before_r_calls + 3u && r_rec.last_notif == NSI_DELETE_INSTANCE);
    } else {
        CHECK(r_rec.calls == before_r_calls);
    }
    CHECK(pDereg(&mod_ipv4, NSI_IP_FORWARD_TABLE, h_r) == ERROR_SUCCESS);

    /* 6c. IPv4 neighbour mutation via Create/Set/DeleteIpNetEntry */
    RecState n_rec;
    memset(&n_rec, 0, sizeof(n_rec));
    n_rec.magic = 0xC137BEEFu;
    HANDLE h_n = NULL;
    CHECK(pReg(&mod_ipv4, NSI_IP_NEIGHBOUR_TABLE, record_cb, 0u, &n_rec, &h_n) == ERROR_SUCCESS);

    G_MIB_IPNETROW nrow;
    memset(&nrow, 0, sizeof(nrow));
    nrow.dwIndex = lo_idx;
    nrow.dwPhysAddrLen = 6u;
    nrow.bPhysAddr[0] = 0x02; nrow.bPhysAddr[5] = 0x37;
    nrow.dwAddr = 0x890200C0u; /* 192.0.2.137 */
    nrow.dwType = 4u; /* static */
    DWORD n_rc = pCreateNet(&nrow);
    CHECK(n_rc == ERROR_SUCCESS || n_rc == ERROR_ACCESS_DENIED);
    if (n_rc == ERROR_SUCCESS) {
        CHECK(n_rec.calls == 1u && n_rec.last_notif == NSI_ADD_INSTANCE);
        CHECK(n_rec.last_key_len == sizeof(G_NSI_IPV4_NEIGHBOUR_KEY));
        G_NSI_IPV4_NEIGHBOUR_KEY got_nk;
        memcpy(&got_nk, n_rec.last_key, sizeof(got_nk));
        CHECK(got_nk.Luid == lo_luid && got_nk.Addr[0] == 192 && got_nk.Addr[3] == 137);

        nrow.bPhysAddr[5] = 0x38;
        CHECK(pSetNet(&nrow) == ERROR_SUCCESS);
        CHECK(n_rec.calls == 2u && n_rec.last_notif == NSI_PARAMETER_NOTIFICATION);

        CHECK(pDelNet(&nrow) == ERROR_SUCCESS);
        CHECK(n_rec.calls == 3u && n_rec.last_notif == NSI_DELETE_INSTANCE);
    } else {
        CHECK(n_rec.calls == 0u);
    }
    CHECK(pDereg(&mod_ipv4, NSI_IP_NEIGHBOUR_TABLE, h_n) == ERROR_SUCCESS);

    CHECK(FreeLibrary(ip));
    CHECK(FreeLibrary(nsi));
    puts("PASS zero_change137");
    return 0;
}
