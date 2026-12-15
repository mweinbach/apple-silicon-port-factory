// Win64 guest test for win32u!NtDxgkDispMgrOperation(const packet32 *)
// (Win11 26100.863 dxgkrnl.sys RVA 0x402fd0).
//
// Verifies:
// - 32-byte (0x20) read-only packet ABI: Operation:u32 at +0, Manager:HANDLE
//   at +8, Port:HANDLE at +16, ConnectBroker at +24 (Pad0 at +4 ignored).
// - Pointer faults (NULL, PAGE_NOACCESS, guard-page straddles covering +0..+32)
//   fail with STATUS_INVALID_PARAMETER (0xC000000D); PAGE_READONLY succeeds.
// - Strict validation order:
//   1. Manager handle validation (DxgkDisplayManagerObject, required access
//      0x20000 READ_CONTROL): invalid/closed -> STATUS_INVALID_HANDLE,
//      wrong type -> STATUS_OBJECT_TYPE_MISMATCH, insufficient access ->
//      STATUS_ACCESS_DENIED — all before checking Operation == 1.
//   2. Operation == 1 check: any Operation != 1 returns
//      STATUS_INVALID_PARAMETER — after manager validation and before port
//      handle/type/access validation.
//   3. ALPC Port validation (NtCreatePort, full access 0x1F0001): invalid/
//      closed -> STATUS_INVALID_HANDLE, wrong type ->
//      STATUS_OBJECT_TYPE_MISMATCH, reduced-access duplicates missing any bit
//      of 0x1F0001 -> STATUS_ACCESS_DENIED — before checking ConnectBroker.
//   4. ConnectBroker == 0 returns STATUS_SUCCESS with no packet, handle,
//      access, HandleCount, identity, or LastError mutation; nonzero returns
//      STATUS_ACCESS_DENIED with no mutation.
// - Reduced duplicates and widening denial for both DxgkDisplayManagerObject
//   and ALPC Port, object identity via NtCompareObjects across duplicates and
//   distinct instances, unaligned packet buffers (+1/+3/+5/+7 with sentinels),
//   and duplicate lifetime independence after closing originals.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress((mod), #name); \
    CHECK(p##name != NULL)

#define PAGE_STRIDE 0x4000u

#define NT_STATUS_SUCCESS              ((LONG)0x00000000L)
#define NT_STATUS_OBJECT_NAME_EXISTS   ((LONG)0x40000000L)
#define NT_STATUS_INVALID_HANDLE       ((LONG)0xC0000008L)
#define NT_STATUS_INVALID_PARAMETER    ((LONG)0xC000000DL)
#define NT_STATUS_ACCESS_DENIED        ((LONG)0xC0000022L)
#define NT_STATUS_OBJECT_TYPE_MISMATCH ((LONG)0xC0000024L)
#define NT_STATUS_NOT_SAME_OBJECT      ((LONG)0xC00001ACL)

#define NT_OBJ_CASE_INSENSITIVE 0x00000040u
#define NT_OBJ_OPENIF           0x00000080u

#define DISPMGR_REQUIRED_ACCESS 0x00020000u
#define DISPMGR_ALL_ACCESS      0x001F0000u
#define DISPMGR_NO_READ_ACCESS  0x001D0000u
#define PORT_ALL_ACCESS         0x001F0001u

#define OBJ_INFO_BASIC 0u
#define OBJ_INFO_TYPE  2u

typedef struct {
    USHORT Length;
    USHORT MaximumLength;
    ULONG Pad;
    WCHAR *Buffer;
} NtUnicodeString;

typedef struct {
    ULONG Length;
    ULONG Pad0;
    HANDLE RootDirectory;
    NtUnicodeString *ObjectName;
    ULONG Attributes;
    ULONG Pad1;
    void *SecurityDescriptor;
    void *SecurityQualityOfService;
} NtObjectAttributes;

typedef struct {
    NtObjectAttributes *ObjectAttributes;
    ULONG DesiredAccess;
    ULONG Flags;
    HANDLE DispMgrHandle;
} DispMgrCreatePacket;

typedef struct {
    ULONG Operation;
    ULONG Pad0;
    HANDLE Manager;
    HANDLE Port;
    ULONG ConnectBroker;
    ULONG Pad1;
} DispMgrOperationPacket;

typedef struct {
    ULONG Attributes;
    ULONG GrantedAccess;
    ULONG HandleCount;
    ULONG PointerCount;
    ULONG PagedPoolCharge;
    ULONG NonPagedPoolCharge;
    ULONG Reserved[3];
    ULONG NameInfoSize;
    ULONG TypeInfoSize;
    ULONG SecurityDescriptorSize;
    LARGE_INTEGER CreationTime;
} NtObjectBasicInfo;

_Static_assert(sizeof(NtUnicodeString) == 16, "Win64 UNICODE_STRING size");
_Static_assert(sizeof(NtObjectAttributes) == 48, "Win64 OBJECT_ATTRIBUTES size");
_Static_assert(sizeof(DispMgrCreatePacket) == 0x18, "DispMgrCreate packet size");
_Static_assert(sizeof(DispMgrOperationPacket) == 0x20, "DispMgrOperation packet size");
_Static_assert(offsetof(DispMgrOperationPacket, Operation) == 0x00, "Operation offset");
_Static_assert(offsetof(DispMgrOperationPacket, Manager) == 0x08, "Manager offset");
_Static_assert(offsetof(DispMgrOperationPacket, Port) == 0x10, "Port offset");
_Static_assert(offsetof(DispMgrOperationPacket, ConnectBroker) == 0x18, "ConnectBroker offset");
_Static_assert(sizeof(NtObjectBasicInfo) == 56, "OBJECT_BASIC_INFORMATION size");

typedef LONG (WINAPI *PFN_NtGdiDdDDIDispMgrCreate)(void *);
typedef LONG (WINAPI *PFN_NtDxgkDispMgrOperation)(const void *);
typedef LONG (WINAPI *PFN_NtCreatePort)(HANDLE *, NtObjectAttributes *, ULONG, ULONG, ULONG);
typedef LONG (WINAPI *PFN_NtQueryObject)(HANDLE, ULONG, void *, ULONG, ULONG *);
typedef LONG (WINAPI *PFN_NtDuplicateObject)(HANDLE, HANDLE, HANDLE, HANDLE *, ULONG, ULONG, ULONG);
typedef LONG (WINAPI *PFN_NtCompareObjects)(HANDLE, HANDLE);
typedef LONG (WINAPI *PFN_NtClose)(HANDLE);

static void make_named_path(
    WCHAR *dst,
    size_t cap,
    const WCHAR *prefix,
    DWORD pid,
    NtUnicodeString *out_us
) {
    static const WCHAR kHex[] = L"0123456789ABCDEF";
    size_t n = wcslen(prefix);
    if (n + 9u >= cap) {
        n = cap - 10u;
    }
    memcpy(dst, prefix, n * sizeof(WCHAR));
    for (int shift = 28; shift >= 0; shift -= 4) {
        dst[n++] = kHex[(pid >> shift) & 0xFu];
    }
    dst[n] = L'\0';
    out_us->Length = (USHORT)(n * sizeof(WCHAR));
    out_us->MaximumLength = (USHORT)((n + 1u) * sizeof(WCHAR));
    out_us->Pad = 0u;
    out_us->Buffer = dst;
}

static int check_type_name(PFN_NtQueryObject query_obj, HANDLE h, const WCHAR *expected) {
    const USHORT exp_bytes = (USHORT)(wcslen(expected) * sizeof(WCHAR));
    uint64_t storage[64];
    ULONG ret_len = 0;
    memset(storage, 0xCC, sizeof(storage));
    CHECK(query_obj(h, OBJ_INFO_TYPE, storage, (ULONG)sizeof(storage), &ret_len) == NT_STATUS_SUCCESS);
    CHECK(ret_len >= 104u + (ULONG)exp_bytes);

    NtUnicodeString type_us;
    memcpy(&type_us, storage, sizeof(type_us));
    CHECK(type_us.Length == exp_bytes);
    CHECK(type_us.Buffer != NULL);
    CHECK(memcmp(type_us.Buffer, expected, exp_bytes) == 0);
    return 0;
}

static int query_basic(PFN_NtQueryObject query_obj, HANDLE h, NtObjectBasicInfo *out) {
    ULONG ret_len = 0;
    memset(out, 0xCC, sizeof(*out));
    CHECK(query_obj(h, OBJ_INFO_BASIC, out, (ULONG)sizeof(*out), &ret_len) == NT_STATUS_SUCCESS);
    CHECK(ret_len == (ULONG)sizeof(*out));
    return 0;
}

static int create_dispmgr(
    PFN_NtGdiDdDDIDispMgrCreate create_fn,
    NtObjectAttributes *oa,
    ULONG desired_access,
    LONG expected_status,
    HANDLE *out_handle
) {
    DispMgrCreatePacket pkt = { oa, desired_access, 0u, NULL };
    CHECK(create_fn(&pkt) == expected_status);
    CHECK(pkt.DispMgrHandle != NULL);
    *out_handle = pkt.DispMgrHandle;
    return 0;
}

int main(void) {
    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
    CHECK(win32u != NULL && ntdll != NULL);

    BIND(win32u, NtGdiDdDDIDispMgrCreate, PFN_NtGdiDdDDIDispMgrCreate);
    BIND(win32u, NtDxgkDispMgrOperation, PFN_NtDxgkDispMgrOperation);
    BIND(ntdll, NtCreatePort, PFN_NtCreatePort);
    BIND(ntdll, NtQueryObject, PFN_NtQueryObject);
    BIND(ntdll, NtDuplicateObject, PFN_NtDuplicateObject);
    BIND(ntdll, NtCompareObjects, PFN_NtCompareObjects);
    BIND(ntdll, NtClose, PFN_NtClose);

    const DWORD pid = GetCurrentProcessId();
    const HANDLE cur_proc = GetCurrentProcess();
    const HANDLE cur_thread = GetCurrentThread();

    // 1. Create real DxgkDisplayManagerObject and ALPC Port objects + non-matching objects.
    HANDLE mgr_full = NULL;
    HANDLE mgr_read_direct = NULL;
    HANDLE mgr_sync_direct = NULL;
    HANDLE mgr_named = NULL;
    HANDLE mgr_openif = NULL;
    HANDLE mgr_closed = NULL;

    CHECK(create_dispmgr(pNtGdiDdDDIDispMgrCreate, NULL, GENERIC_ALL, NT_STATUS_SUCCESS, &mgr_full) == 0);
    CHECK(create_dispmgr(pNtGdiDdDDIDispMgrCreate, NULL, GENERIC_READ, NT_STATUS_SUCCESS, &mgr_read_direct) == 0);
    CHECK(create_dispmgr(pNtGdiDdDDIDispMgrCreate, NULL, SYNCHRONIZE, NT_STATUS_SUCCESS, &mgr_sync_direct) == 0);
    CHECK(create_dispmgr(pNtGdiDdDDIDispMgrCreate, NULL, GENERIC_ALL, NT_STATUS_SUCCESS, &mgr_closed) == 0);
    CHECK(pNtClose(mgr_closed) == NT_STATUS_SUCCESS);

    WCHAR mgr_path_buf[96];
    NtUnicodeString mgr_us;
    make_named_path(mgr_path_buf, 96u, L"\\BaseNamedObjects\\ZeroManager682_Mgr_", pid, &mgr_us);
    NtObjectAttributes mgr_oa = {
        sizeof(NtObjectAttributes), 0u, NULL, &mgr_us, NT_OBJ_CASE_INSENSITIVE, 0u, NULL, NULL
    };
    CHECK(create_dispmgr(pNtGdiDdDDIDispMgrCreate, &mgr_oa, GENERIC_ALL, NT_STATUS_SUCCESS, &mgr_named) == 0);
    mgr_oa.Attributes = NT_OBJ_CASE_INSENSITIVE | NT_OBJ_OPENIF;
    CHECK(create_dispmgr(pNtGdiDdDDIDispMgrCreate, &mgr_oa, GENERIC_READ, NT_STATUS_OBJECT_NAME_EXISTS, &mgr_openif) == 0);

    CHECK(check_type_name(pNtQueryObject, mgr_full, L"DxgkDisplayManagerObject") == 0);
    CHECK(check_type_name(pNtQueryObject, mgr_read_direct, L"DxgkDisplayManagerObject") == 0);
    CHECK(check_type_name(pNtQueryObject, mgr_sync_direct, L"DxgkDisplayManagerObject") == 0);
    CHECK(check_type_name(pNtQueryObject, mgr_named, L"DxgkDisplayManagerObject") == 0);
    CHECK(check_type_name(pNtQueryObject, mgr_openif, L"DxgkDisplayManagerObject") == 0);

    NtObjectBasicInfo bi;
    CHECK(query_basic(pNtQueryObject, mgr_full, &bi) == 0);
    CHECK(bi.GrantedAccess == DISPMGR_ALL_ACCESS && bi.HandleCount == 1u);
    CHECK(query_basic(pNtQueryObject, mgr_read_direct, &bi) == 0);
    CHECK(bi.GrantedAccess == DISPMGR_REQUIRED_ACCESS && bi.HandleCount == 1u);
    CHECK(query_basic(pNtQueryObject, mgr_sync_direct, &bi) == 0);
    CHECK(bi.GrantedAccess == SYNCHRONIZE && bi.HandleCount == 1u);
    CHECK(query_basic(pNtQueryObject, mgr_named, &bi) == 0);
    CHECK(bi.GrantedAccess == DISPMGR_ALL_ACCESS && bi.HandleCount == 2u);
    CHECK(query_basic(pNtQueryObject, mgr_openif, &bi) == 0);
    CHECK(bi.GrantedAccess == DISPMGR_REQUIRED_ACCESS && bi.HandleCount == 2u);

    WCHAR port1_buf[96], port2_buf[96], port_closed_buf[96];
    NtUnicodeString port1_us, port2_us, port_closed_us;
    make_named_path(port1_buf, 96u, L"\\BaseNamedObjects\\ZeroManager682_Port1_", pid, &port1_us);
    make_named_path(port2_buf, 96u, L"\\BaseNamedObjects\\ZeroManager682_Port2_", pid, &port2_us);
    make_named_path(port_closed_buf, 96u, L"\\BaseNamedObjects\\ZeroManager682_PortC_", pid, &port_closed_us);

    NtObjectAttributes port1_oa = {
        sizeof(NtObjectAttributes), 0u, NULL, &port1_us, NT_OBJ_CASE_INSENSITIVE, 0u, NULL, NULL
    };
    NtObjectAttributes port2_oa = {
        sizeof(NtObjectAttributes), 0u, NULL, &port2_us, NT_OBJ_CASE_INSENSITIVE, 0u, NULL, NULL
    };
    NtObjectAttributes port_closed_oa = {
        sizeof(NtObjectAttributes), 0u, NULL, &port_closed_us, NT_OBJ_CASE_INSENSITIVE, 0u, NULL, NULL
    };

    HANDLE port1 = NULL, port2 = NULL, port_closed = NULL;
    CHECK(pNtCreatePort(&port1, &port1_oa, 64u, 160u, 0u) == NT_STATUS_SUCCESS && port1 != NULL);
    CHECK(pNtCreatePort(&port2, &port2_oa, 64u, 160u, 0u) == NT_STATUS_SUCCESS && port2 != NULL);
    CHECK(pNtCreatePort(&port_closed, &port_closed_oa, 64u, 160u, 0u) == NT_STATUS_SUCCESS && port_closed != NULL);
    CHECK(pNtClose(port_closed) == NT_STATUS_SUCCESS);

    CHECK(check_type_name(pNtQueryObject, port1, L"ALPC Port") == 0);
    CHECK(check_type_name(pNtQueryObject, port2, L"ALPC Port") == 0);
    CHECK(query_basic(pNtQueryObject, port1, &bi) == 0);
    CHECK(bi.GrantedAccess == PORT_ALL_ACCESS);
    CHECK(query_basic(pNtQueryObject, port2, &bi) == 0);
    CHECK(bi.GrantedAccess == PORT_ALL_ACCESS);

    HANDLE ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    HANDLE mtx = CreateMutexW(NULL, FALSE, NULL);
    CHECK(ev != NULL && mtx != NULL);

    // Baseline object identity checks.
    CHECK(pNtCompareObjects(mgr_full, mgr_full) == NT_STATUS_SUCCESS);
    CHECK(pNtCompareObjects(mgr_full, mgr_read_direct) == NT_STATUS_NOT_SAME_OBJECT);
    CHECK(pNtCompareObjects(mgr_named, mgr_openif) == NT_STATUS_SUCCESS);
    CHECK(pNtCompareObjects(mgr_full, mgr_named) == NT_STATUS_NOT_SAME_OBJECT);
    CHECK(pNtCompareObjects(port1, port1) == NT_STATUS_SUCCESS);
    CHECK(pNtCompareObjects(port1, port2) == NT_STATUS_NOT_SAME_OBJECT);
    CHECK(pNtCompareObjects(mgr_full, port1) == NT_STATUS_NOT_SAME_OBJECT);
    CHECK(pNtCompareObjects(port1, ev) == NT_STATUS_NOT_SAME_OBJECT);

    // 2. Pointer faults -> STATUS_INVALID_PARAMETER (full 32-byte capture).
    uint8_t *ro_page = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    uint8_t *noaccess_page = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    uint8_t *guard_pair = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL && noaccess_page != NULL && guard_pair != NULL);

    DispMgrOperationPacket ro_ok = { 1u, 0u, mgr_full, port1, 0u, 0u };
    DispMgrOperationPacket ro_deny = { 1u, 0u, mgr_full, port1, 1u, 0u };
    memcpy(ro_page, &ro_ok, sizeof(ro_ok));
    memcpy(ro_page + 64u, &ro_deny, sizeof(ro_deny));

    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot) != FALSE);
    CHECK(VirtualProtect(noaccess_page, PAGE_STRIDE, PAGE_NOACCESS, &old_prot) != FALSE);
    CHECK(VirtualProtect(guard_pair + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot) != FALSE);

    SetLastError(0x68201001u);
    CHECK(pNtDxgkDispMgrOperation(NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtDxgkDispMgrOperation(noaccess_page) == NT_STATUS_INVALID_PARAMETER);

    // Populate readable prefix before guard boundary with valid Operation/Manager/Port
    // to prove even a partial tail fault across byte +24..+31 fails with INVALID_PARAMETER.
    const size_t straddle_tails[5] = { 1u, 8u, 16u, 24u, 31u };
    for (size_t i = 0; i < 5; i++) {
        size_t readable = straddle_tails[i];
        uint8_t *ptr = guard_pair + PAGE_STRIDE - readable;
        memcpy(ptr, &ro_ok, readable);
        CHECK(pNtDxgkDispMgrOperation(ptr) == NT_STATUS_INVALID_PARAMETER);
    }
    CHECK(GetLastError() == 0x68201001u);

    // 3. Positive cases, PAGE_READONLY input, Pad0 ignored, ConnectBroker=0 vs nonzero, no mutation.
    NtObjectBasicInfo mgr_before, mgr_after, port_before, port_after;
    CHECK(query_basic(pNtQueryObject, mgr_full, &mgr_before) == 0);
    CHECK(query_basic(pNtQueryObject, port1, &port_before) == 0);

    SetLastError(0x68202002u);
    DispMgrOperationPacket pkt = { 1u, 0u, mgr_full, port1, 0u, 0u };
    DispMgrOperationPacket snap = pkt;
    CHECK(pNtDxgkDispMgrOperation(&pkt) == NT_STATUS_SUCCESS);
    CHECK(memcmp(&pkt, &snap, sizeof(pkt)) == 0);
    CHECK(GetLastError() == 0x68202002u);

    CHECK(query_basic(pNtQueryObject, mgr_full, &mgr_after) == 0);
    CHECK(query_basic(pNtQueryObject, port1, &port_after) == 0);
    CHECK(mgr_after.Attributes == mgr_before.Attributes);
    CHECK(mgr_after.GrantedAccess == mgr_before.GrantedAccess);
    CHECK(mgr_after.HandleCount == mgr_before.HandleCount);
    CHECK(port_after.Attributes == port_before.Attributes);
    CHECK(port_after.GrantedAccess == port_before.GrantedAccess);
    CHECK(port_after.HandleCount == port_before.HandleCount);

    // Const packet on PAGE_READONLY succeeds for ConnectBroker=0 and denies for ConnectBroker=1.
    CHECK(pNtDxgkDispMgrOperation(ro_page) == NT_STATUS_SUCCESS);
    CHECK(pNtDxgkDispMgrOperation(ro_page + 64u) == NT_STATUS_ACCESS_DENIED);

    // Operation is u32 at +0; non-zero Pad0 at +4 must be ignored.
    pkt.Operation = 1u;
    pkt.Pad0 = 0xA5A55A5Au;
    pkt.Manager = mgr_full;
    pkt.Port = port1;
    pkt.ConnectBroker = 0u;
    pkt.Pad1 = 0u;
    snap = pkt;
    CHECK(pNtDxgkDispMgrOperation(&pkt) == NT_STATUS_SUCCESS);
    CHECK(memcmp(&pkt, &snap, sizeof(pkt)) == 0);

    // Nonzero ConnectBroker returns STATUS_ACCESS_DENIED without mutating packet or objects.
    const ULONG nonzero_broker[4] = { 1u, 2u, 0xFFu, 0xFFFFFFFFu };
    for (size_t i = 0; i < 4; i++) {
        DispMgrOperationPacket deny_pkt = { 1u, 0u, mgr_full, port1, nonzero_broker[i], 0u };
        DispMgrOperationPacket deny_snap = deny_pkt;
        CHECK(pNtDxgkDispMgrOperation(&deny_pkt) == NT_STATUS_ACCESS_DENIED);
        CHECK(memcmp(&deny_pkt, &deny_snap, sizeof(deny_pkt)) == 0);
    }

    // Subsequent ConnectBroker=0 still succeeds and basic info / identities are untouched.
    pkt = ro_ok;
    CHECK(pNtDxgkDispMgrOperation(&pkt) == NT_STATUS_SUCCESS);
    CHECK(query_basic(pNtQueryObject, mgr_full, &mgr_after) == 0);
    CHECK(query_basic(pNtQueryObject, port1, &port_after) == 0);
    CHECK(mgr_after.GrantedAccess == mgr_before.GrantedAccess && mgr_after.HandleCount == mgr_before.HandleCount);
    CHECK(port_after.GrantedAccess == port_before.GrantedAccess && port_after.HandleCount == port_before.HandleCount);
    CHECK(pNtCompareObjects(mgr_full, port1) == NT_STATUS_NOT_SAME_OBJECT);

    // Direct exact 0x20000 manager, named manager, OBJ_OPENIF manager, and distinct port2.
    const HANDLE good_mgrs[4] = { mgr_read_direct, mgr_named, mgr_openif, mgr_full };
    for (size_t i = 0; i < 4; i++) {
        DispMgrOperationPacket p0 = { 1u, 0u, good_mgrs[i], port2, 0u, 0u };
        DispMgrOperationPacket p1 = { 1u, 0u, good_mgrs[i], port2, 1u, 0u };
        CHECK(pNtDxgkDispMgrOperation(&p0) == NT_STATUS_SUCCESS);
        CHECK(pNtDxgkDispMgrOperation(&p1) == NT_STATUS_ACCESS_DENIED);
    }
    CHECK(GetLastError() == 0x68202002u);

    // 4. Unaligned packet buffers (+1, +3, +5, +7) with sentinel guard bytes.
    uint8_t raw_buf[sizeof(DispMgrOperationPacket) + 16u];
    const size_t unaligned_offs[4] = { 1u, 3u, 5u, 7u };
    for (size_t i = 0; i < 4; i++) {
        size_t off = unaligned_offs[i];

        memset(raw_buf, 0x5A, sizeof(raw_buf));
        DispMgrOperationPacket u_ok = { 1u, 0x13572468u, mgr_read_direct, port1, 0u, 0u };
        memcpy(raw_buf + off, &u_ok, sizeof(u_ok));
        CHECK(pNtDxgkDispMgrOperation(raw_buf + off) == NT_STATUS_SUCCESS);
        CHECK(memcmp(raw_buf + off, &u_ok, sizeof(u_ok)) == 0);
        for (size_t b = 0; b < off; b++) {
            CHECK(raw_buf[b] == 0x5A);
        }
        for (size_t b = off + sizeof(u_ok); b < sizeof(raw_buf); b++) {
            CHECK(raw_buf[b] == 0x5A);
        }

        DispMgrOperationPacket u_deny = { 1u, 0u, mgr_read_direct, port1, 1u, 0u };
        memcpy(raw_buf + off, &u_deny, sizeof(u_deny));
        CHECK(pNtDxgkDispMgrOperation(raw_buf + off) == NT_STATUS_ACCESS_DENIED);
        CHECK(memcmp(raw_buf + off, &u_deny, sizeof(u_deny)) == 0);

        DispMgrOperationPacket u_badop = { 2u, 0u, mgr_read_direct, port1, 0u, 0u };
        memcpy(raw_buf + off, &u_badop, sizeof(u_badop));
        CHECK(pNtDxgkDispMgrOperation(raw_buf + off) == NT_STATUS_INVALID_PARAMETER);
        CHECK(memcmp(raw_buf + off, &u_badop, sizeof(u_badop)) == 0);
    }

    // 5. Manager duplicates, reduced access, widening denial, identity, type errors,
    //    and precedence BEFORE Operation == 1.
    HANDLE mgr_dup_same = NULL;
    HANDLE mgr_dup_read = NULL;
    HANDLE mgr_dup_no_read = NULL;
    HANDLE mgr_dup_sync = NULL;
    HANDLE mgr_dup_zero = NULL;

    CHECK(pNtDuplicateObject(cur_proc, mgr_full, cur_proc, &mgr_dup_same, 0u, 0u, DUPLICATE_SAME_ACCESS)
          == NT_STATUS_SUCCESS);
    CHECK(pNtDuplicateObject(cur_proc, mgr_full, cur_proc, &mgr_dup_read, DISPMGR_REQUIRED_ACCESS, 0u, 0u)
          == NT_STATUS_SUCCESS);
    CHECK(pNtDuplicateObject(cur_proc, mgr_full, cur_proc, &mgr_dup_no_read, DISPMGR_NO_READ_ACCESS, 0u, 0u)
          == NT_STATUS_SUCCESS);
    CHECK(pNtDuplicateObject(cur_proc, mgr_full, cur_proc, &mgr_dup_sync, SYNCHRONIZE, 0u, 0u)
          == NT_STATUS_SUCCESS);
    CHECK(pNtDuplicateObject(cur_proc, mgr_full, cur_proc, &mgr_dup_zero, 0u, 0u, 0u)
          == NT_STATUS_SUCCESS);

    CHECK(pNtCompareObjects(mgr_full, mgr_dup_same) == NT_STATUS_SUCCESS);
    CHECK(pNtCompareObjects(mgr_full, mgr_dup_read) == NT_STATUS_SUCCESS);
    CHECK(pNtCompareObjects(mgr_full, mgr_dup_no_read) == NT_STATUS_SUCCESS);
    CHECK(pNtCompareObjects(mgr_full, mgr_dup_sync) == NT_STATUS_SUCCESS);
    CHECK(pNtCompareObjects(mgr_full, mgr_dup_zero) == NT_STATUS_SUCCESS);
    CHECK(pNtCompareObjects(mgr_dup_read, mgr_read_direct) == NT_STATUS_NOT_SAME_OBJECT);

    CHECK(query_basic(pNtQueryObject, mgr_dup_same, &bi) == 0 && bi.GrantedAccess == DISPMGR_ALL_ACCESS);
    CHECK(query_basic(pNtQueryObject, mgr_dup_read, &bi) == 0 && bi.GrantedAccess == DISPMGR_REQUIRED_ACCESS);
    CHECK(query_basic(pNtQueryObject, mgr_dup_no_read, &bi) == 0 && bi.GrantedAccess == DISPMGR_NO_READ_ACCESS);
    CHECK(query_basic(pNtQueryObject, mgr_dup_sync, &bi) == 0 && bi.GrantedAccess == SYNCHRONIZE);
    CHECK(query_basic(pNtQueryObject, mgr_dup_zero, &bi) == 0 && bi.GrantedAccess == 0u);
    CHECK(bi.HandleCount == 6u);

    // Widening a reduced manager duplicate must be denied.
    HANDLE mgr_widen = NULL;
    CHECK(pNtDuplicateObject(cur_proc, mgr_dup_no_read, cur_proc, &mgr_widen, DISPMGR_REQUIRED_ACCESS, 0u, 0u)
          == NT_STATUS_ACCESS_DENIED);
    CHECK(mgr_widen == NULL);

    // Sufficient manager duplicates succeed with ConnectBroker=0 and deny with ConnectBroker=1.
    {
        DispMgrOperationPacket p_same0 = { 1u, 0u, mgr_dup_same, port1, 0u, 0u };
        DispMgrOperationPacket p_same1 = { 1u, 0u, mgr_dup_same, port1, 1u, 0u };
        DispMgrOperationPacket p_read0 = { 1u, 0u, mgr_dup_read, port1, 0u, 0u };
        DispMgrOperationPacket p_read1 = { 1u, 0u, mgr_dup_read, port1, 1u, 0u };
        CHECK(pNtDxgkDispMgrOperation(&p_same0) == NT_STATUS_SUCCESS);
        CHECK(pNtDxgkDispMgrOperation(&p_same1) == NT_STATUS_ACCESS_DENIED);
        CHECK(pNtDxgkDispMgrOperation(&p_read0) == NT_STATUS_SUCCESS);
        CHECK(pNtDxgkDispMgrOperation(&p_read1) == NT_STATUS_ACCESS_DENIED);
    }

    // Reduced manager handles lacking 0x20000 fail with STATUS_ACCESS_DENIED even before Operation == 1.
    const HANDLE low_mgrs[4] = { mgr_dup_no_read, mgr_dup_sync, mgr_dup_zero, mgr_sync_direct };
    for (size_t i = 0; i < 4; i++) {
        DispMgrOperationPacket p_op1 = { 1u, 0u, low_mgrs[i], port1, 0u, 0u };
        DispMgrOperationPacket p_op0 = { 0u, 0u, low_mgrs[i], NULL, 0u, 0u };
        DispMgrOperationPacket p_op2 = { 2u, 0u, low_mgrs[i], ev, 0u, 0u };
        CHECK(pNtDxgkDispMgrOperation(&p_op1) == NT_STATUS_ACCESS_DENIED);
        CHECK(pNtDxgkDispMgrOperation(&p_op0) == NT_STATUS_ACCESS_DENIED);
        CHECK(pNtDxgkDispMgrOperation(&p_op2) == NT_STATUS_ACCESS_DENIED);
    }

    // Invalid manager handles fail with STATUS_INVALID_HANDLE before Operation == 1.
    const HANDLE bad_mgrs[3] = { NULL, (HANDLE)(ULONG_PTR)0xDEADBEEFu, mgr_closed };
    for (size_t i = 0; i < 3; i++) {
        DispMgrOperationPacket p_op1 = { 1u, 0u, bad_mgrs[i], port1, 0u, 0u };
        DispMgrOperationPacket p_op0 = { 0u, 0u, bad_mgrs[i], NULL, 1u, 0u };
        CHECK(pNtDxgkDispMgrOperation(&p_op1) == NT_STATUS_INVALID_HANDLE);
        CHECK(pNtDxgkDispMgrOperation(&p_op0) == NT_STATUS_INVALID_HANDLE);
    }

    // Wrong-type manager handles fail with STATUS_OBJECT_TYPE_MISMATCH before Operation == 1.
    const HANDLE wrong_mgrs[5] = { ev, mtx, port1, cur_proc, cur_thread };
    for (size_t i = 0; i < 5; i++) {
        DispMgrOperationPacket p_op1 = { 1u, 0u, wrong_mgrs[i], port1, 0u, 0u };
        DispMgrOperationPacket p_op0 = { 0u, 0u, wrong_mgrs[i], NULL, 1u, 0u };
        CHECK(pNtDxgkDispMgrOperation(&p_op1) == NT_STATUS_OBJECT_TYPE_MISMATCH);
        CHECK(pNtDxgkDispMgrOperation(&p_op0) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    }

    // 6. Port duplicates, reduced access (each missing bit of 0x1F0001), widening denial,
    //    identity, Operation != 1 precedence before port checks, and port type errors.
    HANDLE port_dup_same = NULL;
    HANDLE port_dup_all = NULL;
    HANDLE port_no_connect = NULL;

    CHECK(pNtDuplicateObject(cur_proc, port1, cur_proc, &port_dup_same, 0u, 0u, DUPLICATE_SAME_ACCESS)
          == NT_STATUS_SUCCESS);
    CHECK(pNtDuplicateObject(cur_proc, port1, cur_proc, &port_dup_all, PORT_ALL_ACCESS, 0u, 0u)
          == NT_STATUS_SUCCESS);
    CHECK(pNtDuplicateObject(cur_proc, port1, cur_proc, &port_no_connect, PORT_ALL_ACCESS & ~1u, 0u, 0u)
          == NT_STATUS_SUCCESS);

    CHECK(check_type_name(pNtQueryObject, port_dup_same, L"ALPC Port") == 0);
    CHECK(check_type_name(pNtQueryObject, port_dup_all, L"ALPC Port") == 0);
    CHECK(check_type_name(pNtQueryObject, port_no_connect, L"ALPC Port") == 0);
    CHECK(pNtCompareObjects(port1, port_dup_same) == NT_STATUS_SUCCESS);
    CHECK(pNtCompareObjects(port1, port_dup_all) == NT_STATUS_SUCCESS);
    CHECK(pNtCompareObjects(port1, port_no_connect) == NT_STATUS_SUCCESS);
    CHECK(pNtCompareObjects(port2, port_dup_same) == NT_STATUS_NOT_SAME_OBJECT);
    CHECK(pNtCompareObjects(port2, port_no_connect) == NT_STATUS_NOT_SAME_OBJECT);
    CHECK(query_basic(pNtQueryObject, port_dup_same, &bi) == 0 && bi.GrantedAccess == PORT_ALL_ACCESS);
    CHECK(query_basic(pNtQueryObject, port_dup_all, &bi) == 0 && bi.GrantedAccess == PORT_ALL_ACCESS);
    CHECK(query_basic(pNtQueryObject, port_no_connect, &bi) == 0 && bi.GrantedAccess == (PORT_ALL_ACCESS & ~1u));

    // Operation != 1 with valid manager returns STATUS_INVALID_PARAMETER BEFORE port handle/type/access checks.
    const ULONG bad_ops[6] = { 0u, 2u, 3u, 0x100u, 0x80000000u, 0xFFFFFFFFu };
    for (size_t i = 0; i < 6; i++) {
        DispMgrOperationPacket op_valid_port = { bad_ops[i], 0u, mgr_full, port1, 0u, 0u };
        DispMgrOperationPacket op_broker1    = { bad_ops[i], 0u, mgr_dup_read, port1, 1u, 0u };
        DispMgrOperationPacket op_null_port  = { bad_ops[i], 0u, mgr_full, NULL, 1u, 0u };
        DispMgrOperationPacket op_wrong_port = { bad_ops[i], 0u, mgr_full, ev, 1u, 0u };
        DispMgrOperationPacket op_low_port   = { bad_ops[i], 0u, mgr_full, port_no_connect, 1u, 0u };
        CHECK(pNtDxgkDispMgrOperation(&op_valid_port) == NT_STATUS_INVALID_PARAMETER);
        CHECK(pNtDxgkDispMgrOperation(&op_broker1) == NT_STATUS_INVALID_PARAMETER);
        CHECK(pNtDxgkDispMgrOperation(&op_null_port) == NT_STATUS_INVALID_PARAMETER);
        CHECK(pNtDxgkDispMgrOperation(&op_wrong_port) == NT_STATUS_INVALID_PARAMETER);
        CHECK(pNtDxgkDispMgrOperation(&op_low_port) == NT_STATUS_INVALID_PARAMETER);
    }

    // Full-access port duplicates succeed with ConnectBroker=0 and deny with ConnectBroker=1.
    {
        DispMgrOperationPacket p_same0 = { 1u, 0u, mgr_full, port_dup_same, 0u, 0u };
        DispMgrOperationPacket p_same1 = { 1u, 0u, mgr_full, port_dup_same, 1u, 0u };
        DispMgrOperationPacket p_all0  = { 1u, 0u, mgr_dup_read, port_dup_all, 0u, 0u };
        DispMgrOperationPacket p_all1  = { 1u, 0u, mgr_dup_read, port_dup_all, 1u, 0u };
        CHECK(pNtDxgkDispMgrOperation(&p_same0) == NT_STATUS_SUCCESS);
        CHECK(pNtDxgkDispMgrOperation(&p_same1) == NT_STATUS_ACCESS_DENIED);
        CHECK(pNtDxgkDispMgrOperation(&p_all0) == NT_STATUS_SUCCESS);
        CHECK(pNtDxgkDispMgrOperation(&p_all1) == NT_STATUS_ACCESS_DENIED);
    }

    // Reduced-access port duplicates missing each individual bit of 0x1F0001 and minimal subsets.
    const ULONG reduced_port_masks[9] = {
        0x001F0000u, // missing PORT_CONNECT (0x1)
        0x000F0001u, // missing SYNCHRONIZE (0x100000)
        0x001D0001u, // missing READ_CONTROL (0x20000)
        0x001E0001u, // missing DELETE (0x10000)
        0x001B0001u, // missing WRITE_DAC (0x40000)
        0x00170001u, // missing WRITE_OWNER (0x80000)
        0x00020000u, // READ_CONTROL only
        0x00000001u, // PORT_CONNECT only
        0x00000000u  // no rights
    };
    for (size_t i = 0; i < 9; i++) {
        HANDLE pdup = NULL;
        CHECK(pNtDuplicateObject(cur_proc, port1, cur_proc, &pdup, reduced_port_masks[i], 0u, 0u)
              == NT_STATUS_SUCCESS);
        CHECK(pdup != NULL && pdup != port1);
        CHECK(check_type_name(pNtQueryObject, pdup, L"ALPC Port") == 0);
        CHECK(pNtCompareObjects(port1, pdup) == NT_STATUS_SUCCESS);
        CHECK(pNtCompareObjects(port2, pdup) == NT_STATUS_NOT_SAME_OBJECT);
        CHECK(query_basic(pNtQueryObject, pdup, &bi) == 0);
        CHECK(bi.GrantedAccess == reduced_port_masks[i]);

        // Attempting to widen back to PORT_ALL_ACCESS must fail with STATUS_ACCESS_DENIED.
        HANDLE pwiden = NULL;
        CHECK(pNtDuplicateObject(cur_proc, pdup, cur_proc, &pwiden, PORT_ALL_ACCESS, 0u, 0u)
              == NT_STATUS_ACCESS_DENIED);
        CHECK(pwiden == NULL);

        // ConnectBroker=0 proves STATUS_ACCESS_DENIED comes from port 0x1F0001 access validation.
        DispMgrOperationPacket p_low = { 1u, 0u, mgr_full, pdup, 0u, 0u };
        CHECK(pNtDxgkDispMgrOperation(&p_low) == NT_STATUS_ACCESS_DENIED);

        CHECK(pNtClose(pdup) == NT_STATUS_SUCCESS);
        CHECK(pNtDxgkDispMgrOperation(&p_low) == NT_STATUS_INVALID_HANDLE);
    }

    // Invalid port handles fail with STATUS_INVALID_HANDLE before ConnectBroker check.
    const HANDLE bad_ports[3] = { NULL, (HANDLE)(ULONG_PTR)0xCAFEBABEu, port_closed };
    for (size_t i = 0; i < 3; i++) {
        DispMgrOperationPacket p0 = { 1u, 0u, mgr_full, bad_ports[i], 0u, 0u };
        DispMgrOperationPacket p1 = { 1u, 0u, mgr_full, bad_ports[i], 1u, 0u };
        CHECK(pNtDxgkDispMgrOperation(&p0) == NT_STATUS_INVALID_HANDLE);
        CHECK(pNtDxgkDispMgrOperation(&p1) == NT_STATUS_INVALID_HANDLE);
    }

    // Wrong-type port handles fail with STATUS_OBJECT_TYPE_MISMATCH before ConnectBroker check.
    const HANDLE wrong_ports[5] = { ev, mtx, mgr_full, cur_proc, cur_thread };
    for (size_t i = 0; i < 5; i++) {
        DispMgrOperationPacket p0 = { 1u, 0u, mgr_full, wrong_ports[i], 0u, 0u };
        DispMgrOperationPacket p1 = { 1u, 0u, mgr_full, wrong_ports[i], 1u, 0u };
        CHECK(pNtDxgkDispMgrOperation(&p0) == NT_STATUS_OBJECT_TYPE_MISMATCH);
        CHECK(pNtDxgkDispMgrOperation(&p1) == NT_STATUS_OBJECT_TYPE_MISMATCH);
    }

    // 7. Closing originals leaves valid duplicates operational and rejects closed originals.
    CHECK(pNtClose(mgr_full) == NT_STATUS_SUCCESS);
    {
        DispMgrOperationPacket p_dead_mgr = { 1u, 0u, mgr_full, port1, 0u, 0u };
        DispMgrOperationPacket p_live_dup = { 1u, 0u, mgr_dup_read, port1, 0u, 0u };
        CHECK(pNtDxgkDispMgrOperation(&p_dead_mgr) == NT_STATUS_INVALID_HANDLE);
        CHECK(pNtDxgkDispMgrOperation(&p_live_dup) == NT_STATUS_SUCCESS);
    }

    CHECK(pNtClose(port1) == NT_STATUS_SUCCESS);
    {
        DispMgrOperationPacket p_dead_port = { 1u, 0u, mgr_dup_read, port1, 0u, 0u };
        DispMgrOperationPacket p_live_both0 = { 1u, 0u, mgr_dup_read, port_dup_same, 0u, 0u };
        DispMgrOperationPacket p_live_both1 = { 1u, 0u, mgr_dup_read, port_dup_same, 1u, 0u };
        CHECK(pNtDxgkDispMgrOperation(&p_dead_port) == NT_STATUS_INVALID_HANDLE);
        CHECK(pNtDxgkDispMgrOperation(&p_live_both0) == NT_STATUS_SUCCESS);
        CHECK(pNtDxgkDispMgrOperation(&p_live_both1) == NT_STATUS_ACCESS_DENIED);
    }

    CHECK(GetLastError() == 0x68202002u);

    // Cleanup.
    CHECK(pNtClose(port_no_connect) == NT_STATUS_SUCCESS);
    CHECK(pNtClose(port_dup_all) == NT_STATUS_SUCCESS);
    CHECK(pNtClose(port_dup_same) == NT_STATUS_SUCCESS);
    CHECK(pNtClose(port2) == NT_STATUS_SUCCESS);
    CHECK(pNtClose(mgr_dup_zero) == NT_STATUS_SUCCESS);
    CHECK(pNtClose(mgr_dup_sync) == NT_STATUS_SUCCESS);
    CHECK(pNtClose(mgr_dup_no_read) == NT_STATUS_SUCCESS);
    CHECK(pNtClose(mgr_dup_read) == NT_STATUS_SUCCESS);
    CHECK(pNtClose(mgr_dup_same) == NT_STATUS_SUCCESS);
    CHECK(pNtClose(mgr_openif) == NT_STATUS_SUCCESS);
    CHECK(pNtClose(mgr_named) == NT_STATUS_SUCCESS);
    CHECK(pNtClose(mgr_sync_direct) == NT_STATUS_SUCCESS);
    CHECK(pNtClose(mgr_read_direct) == NT_STATUS_SUCCESS);
    CHECK(CloseHandle(mtx) != FALSE);
    CHECK(CloseHandle(ev) != FALSE);
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE) != FALSE);
    CHECK(VirtualFree(noaccess_page, 0, MEM_RELEASE) != FALSE);
    CHECK(VirtualFree(guard_pair, 0, MEM_RELEASE) != FALSE);

    puts("PASS zero_manager682");
    return 0;
}
