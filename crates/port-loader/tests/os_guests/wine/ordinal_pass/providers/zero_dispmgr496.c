// Win64 guest test for win32u!NtGdiDdDDIDispMgrCreate
// (Win11 26100.863 dxgkrnl.sys RVA 0x3b8b30).
//
// Verifies:
// - 0x18-byte packet ABI (+0 POBJECT_ATTRIBUTES, +8 DesiredAccess,
//   +12 Flags=0 only, +16 HANDLE out) and NTSTATUS returns.
// - Invalid packet rejection (NULL, PAGE_READONLY, PAGE_NOACCESS straddle,
//   invalid OBJECT_ATTRIBUTES.Length) and unsupported broker flags.
// - Genuine DxgkDisplayManagerObject lifetime via NtQueryObject:
//   type name "DxgkDisplayManagerObject", GenericMapping at +68
//   (READ_CONTROL x3, GenericAll 0x1f0000), ValidAccessMask at +84 (0x1f0000),
//   ObjectNameInformation (unnamed and \BaseNamedObjects\...),
//   ObjectBasicInformation granted access and exact HandleCount (not PointerCount),
//   and OBJ_INHERIT reflection via basic info, handle flags, and GetHandleInformation.
// - Name collision (STATUS_OBJECT_NAME_COLLISION 0xC0000035) and OBJ_OPENIF
//   (STATUS_OBJECT_NAME_EXISTS 0x40000000) with same grant.
// - Handle duplication with DUPLICATE_SAME_ACCESS and narrowed grant
//   (plus widening denial with STATUS_ACCESS_DENIED).
// - Last handle close destroys the \BaseNamedObjects\... name.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#define PAGE_STRIDE 0x4000u

#define NT_STATUS_SUCCESS               ((LONG)0x00000000L)
#define NT_STATUS_OBJECT_NAME_EXISTS    ((LONG)0x40000000L)
#define NT_STATUS_INVALID_HANDLE        ((LONG)0xC0000008L)
#define NT_STATUS_INVALID_PARAMETER     ((LONG)0xC000000DL)
#define NT_STATUS_ACCESS_DENIED         ((LONG)0xC0000022L)
#define NT_STATUS_NOT_SUPPORTED         ((LONG)0xC00000BBL)
#define NT_STATUS_OBJECT_NAME_COLLISION ((LONG)0xC0000035L)

#define NT_OBJ_INHERIT          0x00000002u
#define NT_OBJ_CASE_INSENSITIVE 0x00000040u
#define NT_OBJ_OPENIF           0x00000080u

#define DISPMGR_ALL_ACCESS      0x001F0000u
#define OBJ_INFO_BASIC          0u
#define OBJ_INFO_NAME           1u
#define OBJ_INFO_TYPE           2u
#define OBJ_INFO_HANDLE_FLAGS   4u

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

typedef struct {
    BYTE Inherit;
    BYTE ProtectFromClose;
} NtObjectHandleFlagInfo;

_Static_assert(sizeof(NtUnicodeString) == 16, "Win64 UNICODE_STRING size");
_Static_assert(sizeof(NtObjectAttributes) == 48, "Win64 OBJECT_ATTRIBUTES size");
_Static_assert(sizeof(DispMgrCreatePacket) == 0x18, "DispMgrCreate packet size");
_Static_assert(offsetof(DispMgrCreatePacket, ObjectAttributes) == 0x00, "OA offset");
_Static_assert(offsetof(DispMgrCreatePacket, DesiredAccess) == 0x08, "DesiredAccess offset");
_Static_assert(offsetof(DispMgrCreatePacket, Flags) == 0x0C, "Flags offset");
_Static_assert(offsetof(DispMgrCreatePacket, DispMgrHandle) == 0x10, "DispMgrHandle offset");
_Static_assert(sizeof(NtObjectBasicInfo) == 56, "OBJECT_BASIC_INFORMATION size");
_Static_assert(sizeof(NtObjectHandleFlagInfo) == 2, "OBJECT_HANDLE_FLAG_INFORMATION size");

typedef LONG (WINAPI *PFN_NtGdiDdDDIDispMgrCreate)(void *);
typedef LONG (WINAPI *PFN_NtQueryObject)(HANDLE, ULONG, void *, ULONG, ULONG *);
typedef LONG (WINAPI *PFN_NtDuplicateObject)(HANDLE, HANDLE, HANDLE, HANDLE *, ULONG, ULONG, ULONG);
typedef LONG (WINAPI *PFN_NtClose)(HANDLE);
typedef LONG (WINAPI *PFN_NtCompareObjects)(HANDLE, HANDLE);

static int check_type_info(PFN_NtQueryObject query_obj, HANDLE h) {
    static const WCHAR kTypeName[] = L"DxgkDisplayManagerObject";
    const USHORT exp_bytes = (USHORT)(sizeof(kTypeName) - sizeof(WCHAR));
    uint64_t storage[64];
    ULONG ret_len = 0;
    memset(storage, 0xCC, sizeof(storage));
    CHECK(query_obj(h, OBJ_INFO_TYPE, storage, (ULONG)sizeof(storage), &ret_len) == NT_STATUS_SUCCESS);
    CHECK(ret_len >= 104u + (ULONG)exp_bytes);

    NtUnicodeString type_us;
    memcpy(&type_us, storage, sizeof(type_us));
    CHECK(type_us.Length == exp_bytes);
    CHECK(type_us.Buffer != NULL);
    CHECK(memcmp(type_us.Buffer, kTypeName, exp_bytes) == 0);

    const uint8_t *raw = (const uint8_t *)storage;
    uint32_t generic_map[4] = {0};
    uint32_t valid_mask = 0;
    memcpy(generic_map, raw + 68, sizeof(generic_map));
    memcpy(&valid_mask, raw + 84, sizeof(valid_mask));
    CHECK(generic_map[0] == READ_CONTROL);
    CHECK(generic_map[1] == READ_CONTROL);
    CHECK(generic_map[2] == READ_CONTROL);
    CHECK(generic_map[3] == DISPMGR_ALL_ACCESS);
    CHECK(valid_mask == DISPMGR_ALL_ACCESS);
    return 0;
}

static int check_basic_info(
    PFN_NtQueryObject query_obj,
    HANDLE h,
    uint32_t exp_attrs,
    uint32_t exp_access,
    uint32_t exp_handles
) {
    NtObjectBasicInfo basic;
    ULONG ret_len = 0;
    memset(&basic, 0xCC, sizeof(basic));
    CHECK(query_obj(h, OBJ_INFO_BASIC, &basic, (ULONG)sizeof(basic), &ret_len) == NT_STATUS_SUCCESS);
    CHECK(ret_len == (ULONG)sizeof(basic));
    CHECK(basic.Attributes == exp_attrs);
    CHECK(basic.GrantedAccess == exp_access);
    CHECK(basic.HandleCount == exp_handles);
    return 0;
}

static int check_name_info(PFN_NtQueryObject query_obj, HANDLE h, const WCHAR *exp_name) {
    uint64_t storage[64];
    ULONG ret_len = 0;
    memset(storage, 0xCC, sizeof(storage));
    CHECK(query_obj(h, OBJ_INFO_NAME, storage, (ULONG)sizeof(storage), &ret_len) == NT_STATUS_SUCCESS);
    CHECK(ret_len >= (ULONG)sizeof(NtUnicodeString));

    NtUnicodeString name_us;
    memcpy(&name_us, storage, sizeof(name_us));
    if (exp_name == NULL) {
        CHECK(name_us.Length == 0);
    } else {
        USHORT exp_bytes = (USHORT)(wcslen(exp_name) * sizeof(WCHAR));
        CHECK(name_us.Length == exp_bytes);
        CHECK(name_us.Buffer != NULL);
        CHECK(memcmp(name_us.Buffer, exp_name, exp_bytes) == 0);
    }
    return 0;
}

static int check_inherit_flags(PFN_NtQueryObject query_obj, HANDLE h, int exp_inherit) {
    DWORD hflags = 0xDEADBEEFu;
    CHECK(GetHandleInformation(h, &hflags) != FALSE);
    CHECK(hflags == (exp_inherit ? HANDLE_FLAG_INHERIT : 0u));

    NtObjectHandleFlagInfo hf = {0xAA, 0xBB};
    ULONG ret_len = 0;
    CHECK(query_obj(h, OBJ_INFO_HANDLE_FLAGS, &hf, (ULONG)sizeof(hf), &ret_len) == NT_STATUS_SUCCESS);
    CHECK(ret_len == (ULONG)sizeof(hf));
    CHECK(hf.Inherit == (BYTE)(exp_inherit ? 1 : 0));
    CHECK(hf.ProtectFromClose == 0);
    return 0;
}

int main(void) {
    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    HMODULE ntdll = GetModuleHandleW(L"ntdll.dll");
    CHECK(win32u != NULL && ntdll != NULL);

    BIND(win32u, NtGdiDdDDIDispMgrCreate, PFN_NtGdiDdDDIDispMgrCreate);
    BIND(ntdll, NtQueryObject, PFN_NtQueryObject);
    BIND(ntdll, NtDuplicateObject, PFN_NtDuplicateObject);
    BIND(ntdll, NtClose, PFN_NtClose);
    BIND(ntdll, NtCompareObjects, PFN_NtCompareObjects);

    static WCHAR kNamedPath[] = L"\\BaseNamedObjects\\ZeroDispMgr496_Named";
    NtUnicodeString named_us = {
        (USHORT)(sizeof(kNamedPath) - sizeof(WCHAR)),
        (USHORT)sizeof(kNamedPath),
        0,
        kNamedPath
    };

    // 1. Invalid packets (NULL, PAGE_READONLY, guard straddle, non-zero Flags, bad OA Length).
    uint8_t *ro_page = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    uint8_t *guard_pair = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL && guard_pair != NULL);

    NtObjectAttributes ro_oa = {
        sizeof(NtObjectAttributes), 0, NULL, &named_us, NT_OBJ_CASE_INSENSITIVE, 0, NULL, NULL
    };
    DispMgrCreatePacket ro_pkt = { &ro_oa, GENERIC_ALL, 0, NULL };
    memcpy(ro_page, &ro_pkt, sizeof(ro_pkt));
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot) != FALSE);
    CHECK(VirtualProtect(guard_pair + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot) != FALSE);

    SetLastError(0x49601234u);
    CHECK(pNtGdiDdDDIDispMgrCreate(NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtGdiDdDDIDispMgrCreate(ro_page) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pNtGdiDdDDIDispMgrCreate(guard_pair + PAGE_STRIDE - 8u) == NT_STATUS_INVALID_PARAMETER);

    DispMgrCreatePacket bad_pkt = { NULL, GENERIC_ALL, 1u, NULL };
    CHECK(pNtGdiDdDDIDispMgrCreate(&bad_pkt) == NT_STATUS_NOT_SUPPORTED);
    CHECK(bad_pkt.DispMgrHandle == NULL);

    bad_pkt.Flags = 0x80000000u;
    CHECK(pNtGdiDdDDIDispMgrCreate(&bad_pkt) == NT_STATUS_NOT_SUPPORTED);
    CHECK(bad_pkt.DispMgrHandle == NULL);

    NtObjectAttributes bad_oa = { 16u, 0, NULL, NULL, 0, 0, NULL, NULL };
    bad_pkt.ObjectAttributes = &bad_oa;
    bad_pkt.Flags = 0u;
    CHECK(pNtGdiDdDDIDispMgrCreate(&bad_pkt) == NT_STATUS_INVALID_PARAMETER);
    CHECK(bad_pkt.DispMgrHandle == NULL);
    CHECK(GetLastError() == 0x49601234u);

    // 2. Unnamed creation and generic access mapping (READ/WRITE/EXECUTE -> READ_CONTROL, ALL -> 0x1f0000).
    const uint32_t generic_req[4] = { GENERIC_READ, GENERIC_WRITE, GENERIC_EXECUTE, GENERIC_ALL };
    const uint32_t generic_exp[4] = { READ_CONTROL, READ_CONTROL, READ_CONTROL, DISPMGR_ALL_ACCESS };
    for (size_t i = 0; i < 4; i++) {
        DispMgrCreatePacket pkt = { NULL, generic_req[i], 0u, NULL };
        CHECK(pNtGdiDdDDIDispMgrCreate(&pkt) == NT_STATUS_SUCCESS);
        CHECK(pkt.DispMgrHandle != NULL);
        CHECK(check_type_info(pNtQueryObject, pkt.DispMgrHandle) == 0);
        CHECK(check_basic_info(pNtQueryObject, pkt.DispMgrHandle, 0u, generic_exp[i], 1u) == 0);
        CHECK(check_name_info(pNtQueryObject, pkt.DispMgrHandle, NULL) == 0);
        CHECK(check_inherit_flags(pNtQueryObject, pkt.DispMgrHandle, 0) == 0);
        CHECK(pNtClose(pkt.DispMgrHandle) == NT_STATUS_SUCCESS);
        NtObjectBasicInfo dead;
        CHECK(pNtQueryObject(pkt.DispMgrHandle, OBJ_INFO_BASIC, &dead, (ULONG)sizeof(dead), NULL)
              == NT_STATUS_INVALID_HANDLE);
    }

    // 3. Named creation in \BaseNamedObjects\... with OBJ_INHERIT via unaligned packet buffer.
    //    Succeeding here also confirms the PAGE_READONLY rejection did not leak the name.
    NtObjectAttributes oa = {
        sizeof(NtObjectAttributes), 0, NULL, &named_us,
        NT_OBJ_CASE_INSENSITIVE | NT_OBJ_INHERIT, 0, NULL, NULL
    };
    uint8_t raw_pkt[sizeof(DispMgrCreatePacket) + 2];
    memset(raw_pkt, 0x5A, sizeof(raw_pkt));
    DispMgrCreatePacket pkt = { &oa, GENERIC_ALL, 0u, NULL };
    memcpy(raw_pkt + 1, &pkt, sizeof(pkt));
    CHECK(pNtGdiDdDDIDispMgrCreate(raw_pkt + 1) == NT_STATUS_SUCCESS);
    CHECK(raw_pkt[0] == 0x5A && raw_pkt[sizeof(raw_pkt) - 1] == 0x5A);
    memcpy(&pkt, raw_pkt + 1, sizeof(pkt));
    HANDLE h1 = pkt.DispMgrHandle;
    CHECK(h1 != NULL);

    CHECK(check_type_info(pNtQueryObject, h1) == 0);
    CHECK(pNtQueryObject(h1, OBJ_INFO_TYPE, ro_page, PAGE_STRIDE, NULL) == (LONG)0xc0000005);
    CHECK(pNtQueryObject(h1, OBJ_INFO_BASIC, raw_pkt, sizeof(raw_pkt), (ULONG *)ro_page)
          == (LONG)0xc0000005);
    CHECK(check_basic_info(pNtQueryObject, h1, NT_OBJ_INHERIT, DISPMGR_ALL_ACCESS, 1u) == 0);
    CHECK(check_name_info(pNtQueryObject, h1, kNamedPath) == 0);
    CHECK(check_inherit_flags(pNtQueryObject, h1, 1) == 0);

    // 4. Name collision without OBJ_OPENIF -> STATUS_OBJECT_NAME_COLLISION (0xC0000035).
    oa.Attributes = NT_OBJ_CASE_INSENSITIVE;
    pkt.ObjectAttributes = &oa;
    pkt.DesiredAccess = GENERIC_ALL;
    pkt.Flags = 0u;
    pkt.DispMgrHandle = NULL;
    CHECK(pNtGdiDdDDIDispMgrCreate(&pkt) == NT_STATUS_OBJECT_NAME_COLLISION);
    CHECK(pkt.DispMgrHandle == NULL);
    CHECK(check_basic_info(pNtQueryObject, h1, NT_OBJ_INHERIT, DISPMGR_ALL_ACCESS, 1u) == 0);

    // 5. OBJ_OPENIF with same grant -> STATUS_OBJECT_NAME_EXISTS (0x40000000), HandleCount == 2.
    oa.Attributes = NT_OBJ_CASE_INSENSITIVE | NT_OBJ_OPENIF;
    pkt.ObjectAttributes = &oa;
    pkt.DesiredAccess = GENERIC_ALL;
    pkt.Flags = 0u;
    pkt.DispMgrHandle = NULL;
    CHECK(pNtGdiDdDDIDispMgrCreate(&pkt) == NT_STATUS_OBJECT_NAME_EXISTS);
    HANDLE h2 = pkt.DispMgrHandle;
    CHECK(h2 != NULL && h2 != h1);
    CHECK(pNtCompareObjects(h1, h2) == NT_STATUS_SUCCESS);
    CHECK(check_basic_info(pNtQueryObject, h1, NT_OBJ_INHERIT, DISPMGR_ALL_ACCESS, 2u) == 0);
    CHECK(check_basic_info(pNtQueryObject, h2, 0u, DISPMGR_ALL_ACCESS, 2u) == 0);
    CHECK(check_inherit_flags(pNtQueryObject, h2, 0) == 0);
    CHECK(check_name_info(pNtQueryObject, h2, kNamedPath) == 0);

    // 6. Duplicate with DUPLICATE_SAME_ACCESS and narrowed grant (READ_CONTROL).
    HANDLE cur = GetCurrentProcess();
    HANDLE h_same = NULL;
    CHECK(pNtDuplicateObject(cur, h1, cur, &h_same, 0u, 0u, DUPLICATE_SAME_ACCESS) == NT_STATUS_SUCCESS);
    CHECK(h_same != NULL && h_same != h1 && h_same != h2);
    CHECK(pNtCompareObjects(h1, h_same) == NT_STATUS_SUCCESS);
    CHECK(check_basic_info(pNtQueryObject, h_same, 0u, DISPMGR_ALL_ACCESS, 3u) == 0);
    CHECK(check_basic_info(pNtQueryObject, h1, NT_OBJ_INHERIT, DISPMGR_ALL_ACCESS, 3u) == 0);

    HANDLE h_narrow = NULL;
    CHECK(pNtDuplicateObject(cur, h1, cur, &h_narrow, READ_CONTROL, 0u, 0u) == NT_STATUS_SUCCESS);
    CHECK(h_narrow != NULL && h_narrow != h1 && h_narrow != h2 && h_narrow != h_same);
    CHECK(pNtCompareObjects(h1, h_narrow) == NT_STATUS_SUCCESS);
    CHECK(check_basic_info(pNtQueryObject, h_narrow, 0u, READ_CONTROL, 4u) == 0);
    CHECK(check_basic_info(pNtQueryObject, h1, NT_OBJ_INHERIT, DISPMGR_ALL_ACCESS, 4u) == 0);

    HANDLE h_widen = NULL;
    CHECK(pNtDuplicateObject(cur, h_narrow, cur, &h_widen, DISPMGR_ALL_ACCESS, 0u, 0u)
          == NT_STATUS_ACCESS_DENIED);
    CHECK(h_widen == NULL);
    CHECK(check_basic_info(pNtQueryObject, h_narrow, 0u, READ_CONTROL, 4u) == 0);

    // 7. Closing handles decrements exact HandleCount; last close destroys the name.
    CHECK(pNtClose(h1) == NT_STATUS_SUCCESS);
    NtObjectBasicInfo dead_basic;
    CHECK(pNtQueryObject(h1, OBJ_INFO_BASIC, &dead_basic, (ULONG)sizeof(dead_basic), NULL)
          == NT_STATUS_INVALID_HANDLE);
    CHECK(check_basic_info(pNtQueryObject, h2, 0u, DISPMGR_ALL_ACCESS, 3u) == 0);

    oa.Attributes = NT_OBJ_CASE_INSENSITIVE;
    pkt.DispMgrHandle = NULL;
    CHECK(pNtGdiDdDDIDispMgrCreate(&pkt) == NT_STATUS_OBJECT_NAME_COLLISION);
    CHECK(pkt.DispMgrHandle == NULL);

    CHECK(pNtClose(h2) == NT_STATUS_SUCCESS);
    CHECK(check_basic_info(pNtQueryObject, h_same, 0u, DISPMGR_ALL_ACCESS, 2u) == 0);

    CHECK(pNtClose(h_same) == NT_STATUS_SUCCESS);
    CHECK(check_basic_info(pNtQueryObject, h_narrow, 0u, READ_CONTROL, 1u) == 0);

    pkt.DispMgrHandle = NULL;
    CHECK(pNtGdiDdDDIDispMgrCreate(&pkt) == NT_STATUS_OBJECT_NAME_COLLISION);
    CHECK(pkt.DispMgrHandle == NULL);

    CHECK(pNtClose(h_narrow) == NT_STATUS_SUCCESS);
    CHECK(pNtQueryObject(h_narrow, OBJ_INFO_BASIC, &dead_basic, (ULONG)sizeof(dead_basic), NULL)
          == NT_STATUS_INVALID_HANDLE);

    // Recreating the same name without OBJ_OPENIF now succeeds (name was destroyed on last close).
    oa.Attributes = NT_OBJ_CASE_INSENSITIVE;
    pkt.ObjectAttributes = &oa;
    pkt.DesiredAccess = READ_CONTROL | SYNCHRONIZE;
    pkt.Flags = 0u;
    pkt.DispMgrHandle = NULL;
    CHECK(pNtGdiDdDDIDispMgrCreate(&pkt) == NT_STATUS_SUCCESS);
    HANDLE h_reborn = pkt.DispMgrHandle;
    CHECK(h_reborn != NULL);
    CHECK(check_basic_info(pNtQueryObject, h_reborn, 0u, READ_CONTROL | SYNCHRONIZE, 1u) == 0);
    CHECK(check_name_info(pNtQueryObject, h_reborn, kNamedPath) == 0);
    CHECK(pNtClose(h_reborn) == NT_STATUS_SUCCESS);

    // OBJ_OPENIF after last close creates fresh (STATUS_SUCCESS, not STATUS_OBJECT_NAME_EXISTS).
    oa.Attributes = NT_OBJ_CASE_INSENSITIVE | NT_OBJ_OPENIF;
    pkt.ObjectAttributes = &oa;
    pkt.DesiredAccess = DISPMGR_ALL_ACCESS;
    pkt.Flags = 0u;
    pkt.DispMgrHandle = NULL;
    CHECK(pNtGdiDdDDIDispMgrCreate(&pkt) == NT_STATUS_SUCCESS);
    HANDLE h_fresh = pkt.DispMgrHandle;
    CHECK(h_fresh != NULL);
    CHECK(check_basic_info(pNtQueryObject, h_fresh, 0u, DISPMGR_ALL_ACCESS, 1u) == 0);
    CHECK(pNtClose(h_fresh) == NT_STATUS_SUCCESS);

    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE) != FALSE);
    CHECK(VirtualFree(guard_pair, 0, MEM_RELEASE) != FALSE);

    puts("PASS zero_dispmgr496");
    return 0;
}
