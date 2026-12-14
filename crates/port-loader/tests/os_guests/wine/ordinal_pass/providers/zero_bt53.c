// Dynamic Win64 guest test for pure local bluetoothapis.dll exports (bt53):
//   BluetoothAddressToString
//   BthpTranspose16Bits, BthpTranspose32Bits, BthpTransposeAndExtendBytes
//   BthpInnerRecord, BthpNextRecord, BthpMapStatusToErr
//   BluetoothFind{First,Next}BrowseGroup, BluetoothFindBrowseGroupClose
//   BluetoothFind{First,Next}ClassId, BluetoothFindClassIdClose
//   BluetoothFind{First,Next}ProfileDescriptor, BluetoothFindProfileDescriptorClose
//   BluetoothFind{First,Next}ProtocolDescriptorStack, BluetoothFindProtocolDescriptorStackClose
//   BluetoothFind{First,Next}ProtocolEntry, BluetoothFindProtocolEntryClose
//   BthpCheckForUnsupportedGuid, ShouldForceAuthentication, BthpRegisterForAuthentication
//
// Exercises odd-aligned guest buffers with sentinel guards, [RW | NOACCESS] and
// PAGE_READONLY memory boundary enforcement, SDP record/cursor parsing across
// UUID16/32/128, sequence/alternative protocol stacks, guest-local HKLM policy
// lookups (cleaned up), and callback-validated authentication registration.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#define GET(lib, type, name) \
    type p##name = (type)(void *)GetProcAddress((lib), #name); \
    CHECK(p##name != NULL)

#ifndef ERROR_INVALID_DATA
#define ERROR_INVALID_DATA 13u
#endif
#ifndef ERROR_INSUFFICIENT_BUFFER
#define ERROR_INSUFFICIENT_BUFFER 122u
#endif
#ifndef ERROR_NO_MORE_ITEMS
#define ERROR_NO_MORE_ITEMS 259u
#endif
#ifndef ERROR_NOT_FOUND
#define ERROR_NOT_FOUND 1168u
#endif
#ifndef ERROR_REVISION_MISMATCH
#define ERROR_REVISION_MISMATCH 1306u
#endif

#define BT_SVC_INFO_SIZE       0x5C8u
#define BT_PROF_DESC_SIZE      0x1Cu
#define BT_PROTO_ENTRY_SIZE    0x20u
#define BT_DEV_INFO_SIZE       0x230u

#define BT_VALID_CLASS_ID      0x00000002u
#define BT_VALID_PROTO_LIST    0x00000010u
#define BT_VALID_BROWSE_GROUP  0x00000020u
#define BT_VALID_PROFILE_DESC  0x00000200u

typedef struct _LOCAL_BT_PROFILE_DESC {
    DWORD dwSize;
    BYTE  guidProfile[16];
    DWORD dwMajorVersion;
    DWORD dwMinorVersion;
} LOCAL_BT_PROFILE_DESC;
_Static_assert(sizeof(LOCAL_BT_PROFILE_DESC) == BT_PROF_DESC_SIZE, "profile desc size");

typedef struct _LOCAL_BT_PROTO_ENTRY {
    DWORD       dwSize;
    BYTE        guidProtocol[16];
    DWORD       cbParams;
    const BYTE *pParams;
} LOCAL_BT_PROTO_ENTRY;
_Static_assert(sizeof(LOCAL_BT_PROTO_ENTRY) == BT_PROTO_ENTRY_SIZE, "proto entry size");

typedef struct _LOCAL_BTHP_AUTH_PARAMS {
    DWORD dwSize;
    DWORD isLegacy;
    DWORD authMethodMask;
    DWORD flags;
    DWORD ioCapability;
    DWORD authRequirements;
} LOCAL_BTHP_AUTH_PARAMS;
_Static_assert(sizeof(LOCAL_BTHP_AUTH_PARAMS) == 0x18u, "auth params size");

typedef DWORD (WINAPI *fn_BluetoothAddressToString)(const BYTE *, WCHAR *, DWORD);
typedef USHORT (WINAPI *fn_BthpTranspose16Bits)(USHORT);
typedef DWORD (WINAPI *fn_BthpTranspose32Bits)(DWORD);
typedef BOOL (WINAPI *fn_BthpTransposeAndExtendBytes)(const BYTE *, const BYTE *, DWORD *);
typedef const BYTE *(WINAPI *fn_BthpInnerRecord)(const BYTE *, const BYTE *, DWORD *);
typedef const BYTE *(WINAPI *fn_BthpNextRecord)(const BYTE *, const BYTE *);
typedef DWORD (WINAPI *fn_BthpMapStatusToErr)(BYTE);

typedef HANDLE (WINAPI *fn_BluetoothFindFirstGuid)(const void *, BYTE *);
typedef BOOL (WINAPI *fn_BluetoothFindNextGuid)(HANDLE, BYTE *);
typedef BOOL (WINAPI *fn_BluetoothFindClose)(HANDLE);

typedef HANDLE (WINAPI *fn_BluetoothFindFirstProfileDescriptor)(const void *, LOCAL_BT_PROFILE_DESC *);
typedef BOOL (WINAPI *fn_BluetoothFindNextProfileDescriptor)(HANDLE, LOCAL_BT_PROFILE_DESC *);

typedef HANDLE (WINAPI *fn_BluetoothFindFirstProtocolDescriptorStack)(const void *, HANDLE *);
typedef BOOL (WINAPI *fn_BluetoothFindNextProtocolDescriptorStack)(HANDLE, HANDLE *);

typedef HANDLE (WINAPI *fn_BluetoothFindFirstProtocolEntry)(HANDLE, LOCAL_BT_PROTO_ENTRY *);
typedef BOOL (WINAPI *fn_BluetoothFindNextProtocolEntry)(HANDLE, LOCAL_BT_PROTO_ENTRY *);

typedef BOOL (WINAPI *fn_BthpCheckForUnsupportedGuid)(const BYTE *);
typedef BOOL (WINAPI *fn_ShouldForceAuthentication)(const void *);
typedef DWORD (WINAPI *fn_BthpRegisterForAuthentication)(
    const UINT64 *, HANDLE *, const void *, const void *, const void *, void *, const LOCAL_BTHP_AUTH_PARAMS *);
typedef BOOL (WINAPI *fn_BluetoothUnregisterAuthentication)(HANDLE);
typedef HRESULT (WINAPI *fn_DllCanUnloadNow)(void);

typedef LONG (WINAPI *fn_RegCreateKeyExW)(HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, void *, HKEY *, DWORD *);
typedef LONG (WINAPI *fn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *fn_RegDeleteValueW)(HKEY, LPCWSTR);
typedef LONG (WINAPI *fn_RegCloseKey)(HKEY);

static BOOL CALLBACK guest_auth_cb_legacy(void *pvParam, void *pDevice) {
    (void)pvParam;
    (void)pDevice;
    return TRUE;
}

static BOOL CALLBACK guest_auth_cb_ex(void *pvParam, void *pParams) {
    (void)pvParam;
    (void)pParams;
    return TRUE;
}

static int all_byte(const BYTE *buf, size_t len, BYTE val) {
    for (size_t i = 0; i < len; i++) {
        if (buf[i] != val) return 0;
    }
    return 1;
}

static void make_base_uuid(BYTE out[16], DWORD short_id) {
    static const BYTE bt_base[16] = {
        0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10,
        0x80, 0x00, 0x00, 0x80, 0x5F, 0x9B, 0x34, 0xFB
    };
    memcpy(out, bt_base, 16);
    out[0] = (BYTE)(short_id & 0xFFu);
    out[1] = (BYTE)((short_id >> 8) & 0xFFu);
    out[2] = (BYTE)((short_id >> 16) & 0xFFu);
    out[3] = (BYTE)((short_id >> 24) & 0xFFu);
}

static void write_u32_le(BYTE *p, DWORD v) {
    memcpy(p, &v, sizeof(v));
}

static void write_ptr(BYTE *p, const void *v) {
    uintptr_t u = (uintptr_t)v;
    memcpy(p, &u, sizeof(u));
}

static void init_svc_info(
    BYTE *svc,
    const BYTE *raw,
    DWORD cb_raw,
    DWORD valid_fields,
    const BYTE *p_class,
    const BYTE *p_proto,
    const BYTE *p_browse,
    const BYTE *p_profile
) {
    memset(svc, 0, BT_SVC_INFO_SIZE);
    write_u32_le(svc + 0x00, BT_SVC_INFO_SIZE);
    write_ptr(svc + 0x08, raw);
    write_u32_le(svc + 0x10, cb_raw);
    write_u32_le(svc + 0x14, valid_fields);
    write_ptr(svc + 0x20, p_class);
    write_ptr(svc + 0x40, p_proto);
    write_ptr(svc + 0x50, p_browse);
    write_ptr(svc + 0x78, p_profile);
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE bt = LoadLibraryW(L"bluetoothapis.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(k32 != NULL && bt != NULL && adv != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(bt));

    GET(bt, fn_BluetoothAddressToString, BluetoothAddressToString);
    GET(bt, fn_BthpTranspose16Bits, BthpTranspose16Bits);
    GET(bt, fn_BthpTranspose32Bits, BthpTranspose32Bits);
    GET(bt, fn_BthpTransposeAndExtendBytes, BthpTransposeAndExtendBytes);
    GET(bt, fn_BthpInnerRecord, BthpInnerRecord);
    GET(bt, fn_BthpNextRecord, BthpNextRecord);
    GET(bt, fn_BthpMapStatusToErr, BthpMapStatusToErr);

    GET(bt, fn_BluetoothFindFirstGuid, BluetoothFindFirstBrowseGroup);
    GET(bt, fn_BluetoothFindNextGuid, BluetoothFindNextBrowseGroup);
    GET(bt, fn_BluetoothFindClose, BluetoothFindBrowseGroupClose);

    GET(bt, fn_BluetoothFindFirstGuid, BluetoothFindFirstClassId);
    GET(bt, fn_BluetoothFindNextGuid, BluetoothFindNextClassId);
    GET(bt, fn_BluetoothFindClose, BluetoothFindClassIdClose);

    GET(bt, fn_BluetoothFindFirstProfileDescriptor, BluetoothFindFirstProfileDescriptor);
    GET(bt, fn_BluetoothFindNextProfileDescriptor, BluetoothFindNextProfileDescriptor);
    GET(bt, fn_BluetoothFindClose, BluetoothFindProfileDescriptorClose);

    GET(bt, fn_BluetoothFindFirstProtocolDescriptorStack, BluetoothFindFirstProtocolDescriptorStack);
    GET(bt, fn_BluetoothFindNextProtocolDescriptorStack, BluetoothFindNextProtocolDescriptorStack);
    GET(bt, fn_BluetoothFindClose, BluetoothFindProtocolDescriptorStackClose);

    GET(bt, fn_BluetoothFindFirstProtocolEntry, BluetoothFindFirstProtocolEntry);
    GET(bt, fn_BluetoothFindNextProtocolEntry, BluetoothFindNextProtocolEntry);
    GET(bt, fn_BluetoothFindClose, BluetoothFindProtocolEntryClose);

    GET(bt, fn_BthpCheckForUnsupportedGuid, BthpCheckForUnsupportedGuid);
    GET(bt, fn_ShouldForceAuthentication, ShouldForceAuthentication);
    GET(bt, fn_BthpRegisterForAuthentication, BthpRegisterForAuthentication);
    GET(bt, fn_BluetoothUnregisterAuthentication, BluetoothUnregisterAuthentication);
    GET(bt, fn_DllCanUnloadNow, DllCanUnloadNow);

    GET(adv, fn_RegCreateKeyExW, RegCreateKeyExW);
    GET(adv, fn_RegSetValueExW, RegSetValueExW);
    GET(adv, fn_RegDeleteValueW, RegDeleteValueW);
    GET(adv, fn_RegCloseKey, RegCloseKey);

    /* 1. BluetoothAddressToString: unaligned I/O, short buffer, guard pages, readonly. */
    {
        BYTE addr_raw[10] = { 0xEE, 0xFF, 0xEE, 0xDD, 0xCC, 0xBB, 0xAA, 0x00, 0x00, 0x99 };
        BYTE out_raw[44];
        memset(out_raw, 0xA5, sizeof(out_raw));

        CHECK(pBluetoothAddressToString(addr_raw + 1, (WCHAR *)(void *)(out_raw + 1), 18) == ERROR_SUCCESS);
        CHECK(out_raw[0] == 0xA5u);
        CHECK(all_byte(out_raw + 37, sizeof(out_raw) - 37, 0xA5u));
        static const WCHAR expect[] = L"aa:bb:cc:dd:ee:ff";
        WCHAR copied[18];
        memcpy(copied, out_raw + 1, sizeof(copied));
        CHECK(memcmp(copied, expect, sizeof(expect)) == 0);

        /* Short buffer clears cch bytes and returns ERROR_INSUFFICIENT_BUFFER. */
        BYTE short_raw[24];
        memset(short_raw, 0xCC, sizeof(short_raw));
        CHECK(pBluetoothAddressToString(addr_raw + 1, (WCHAR *)(void *)(short_raw + 1), 17) ==
              ERROR_INSUFFICIENT_BUFFER);
        CHECK(short_raw[0] == 0xCCu);
        CHECK(all_byte(short_raw + 1, 17, 0x00u));
        CHECK(all_byte(short_raw + 18, sizeof(short_raw) - 18, 0xCCu));

        CHECK(pBluetoothAddressToString(NULL, NULL, 0) == ERROR_INSUFFICIENT_BUFFER);
        CHECK(pBluetoothAddressToString(NULL, (WCHAR *)(void *)(out_raw + 1), 18) ==
              ERROR_INVALID_PARAMETER);
        CHECK(pBluetoothAddressToString(addr_raw + 1, (WCHAR *)(void *)(out_raw + 1), 0x80000000u) ==
              (DWORD)E_INVALIDARG);

        /* Guard-page and PAGE_READONLY checks. */
        SYSTEM_INFO si;
        GetSystemInfo(&si);
        SIZE_T pg = si.dwAllocationGranularity;
        BYTE *pair = (BYTE *)VirtualAlloc(NULL, pg * 2, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
        CHECK(pair != NULL);
        DWORD old_prot = 0;
        CHECK(VirtualProtect(pair + pg, pg, PAGE_NOACCESS, &old_prot));
        BYTE *guard = pair + pg;

        /* 36 bytes before guard: succeeds; 35 bytes before guard: rejected cleanly. */
        CHECK(pBluetoothAddressToString(addr_raw + 1, (WCHAR *)(void *)(guard - 36), 18) ==
              ERROR_SUCCESS);
        memset(guard - 35, 0x5Au, 35);
        CHECK(pBluetoothAddressToString(addr_raw + 1, (WCHAR *)(void *)(guard - 35), 18) ==
              ERROR_INVALID_PARAMETER);
        CHECK(all_byte(guard - 35, 35, 0x5Au));

        /* PAGE_READONLY output rejected without faulting. */
        CHECK(VirtualProtect(pair, pg, PAGE_READONLY, &old_prot));
        CHECK(pBluetoothAddressToString(addr_raw + 1, (WCHAR *)(void *)pair, 18) ==
              ERROR_INVALID_PARAMETER);
        CHECK(VirtualFree(pair, 0, MEM_RELEASE));
    }

    /* 2. BthpTranspose16Bits, BthpTranspose32Bits, BthpTransposeAndExtendBytes, BthpMapStatusToErr. */
    {
        CHECK(pBthpTranspose16Bits(0x0000u) == 0x0000u);
        CHECK(pBthpTranspose16Bits(0x1234u) == 0x3412u);
        CHECK(pBthpTranspose32Bits(0x12345678u) == 0x78563412u);
        CHECK(pBthpTranspose32Bits(0xA0B1C2D3u) == 0xD3C2B1A0u);

        static const BYTE elems[11] = {
            0x08, 0x7Au,
            0x09, 0x12u, 0x34u,
            0x0A, 0xDEu, 0xADu, 0xBEu, 0xEFu,
            0x0Bu
        };
        const BYTE *end = elems + sizeof(elems);
        BYTE val_raw[8];
        memset(val_raw, 0x5A, sizeof(val_raw));
        DWORD *u_out = (DWORD *)(void *)(val_raw + 1);
        DWORD v = 0;

        SetLastError(0x1234u);
        CHECK(pBthpTransposeAndExtendBytes(elems + 0, end, u_out) == TRUE);
        memcpy(&v, u_out, 4);
        CHECK(v == 0x7Au && GetLastError() == 0x1234u);

        CHECK(pBthpTransposeAndExtendBytes(elems + 2, end, u_out) == TRUE);
        memcpy(&v, u_out, 4);
        CHECK(v == 0x1234u);

        CHECK(pBthpTransposeAndExtendBytes(elems + 5, end, u_out) == TRUE);
        memcpy(&v, u_out, 4);
        CHECK(v == 0xDEADBEEFu);
        CHECK(val_raw[0] == 0x5Au && all_byte(val_raw + 5, 3, 0x5Au));

        /* Truncation and unsupported size_desc=3 fail with ERROR_INVALID_DATA and zero out. */
        CHECK(pBthpTransposeAndExtendBytes(elems + 5, elems + 8, u_out) == FALSE);
        memcpy(&v, u_out, 4);
        CHECK(v == 0u && GetLastError() == ERROR_INVALID_DATA);

        CHECK(pBthpTransposeAndExtendBytes(elems + 10, end, u_out) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_DATA);

        CHECK(pBthpTransposeAndExtendBytes(elems, end, NULL) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

        /* HCI error table spot checks across every mapped bucket + default. */
        CHECK(pBthpMapStatusToErr(0x00u) == ERROR_SUCCESS);
        CHECK(pBthpMapStatusToErr(0x02u) == 1167u);
        CHECK(pBthpMapStatusToErr(0x03u) == 31u);
        CHECK(pBthpMapStatusToErr(0x04u) == 258u);
        CHECK(pBthpMapStatusToErr(0x05u) == 1244u);
        CHECK(pBthpMapStatusToErr(0x06u) == 1244u);
        CHECK(pBthpMapStatusToErr(0x07u) == 8u);
        CHECK(pBthpMapStatusToErr(0x08u) == 258u);
        CHECK(pBthpMapStatusToErr(0x09u) == 71u);
        CHECK(pBthpMapStatusToErr(0x15u) == 1256u);
        CHECK(pBthpMapStatusToErr(0x16u) == 240u);
        CHECK(pBthpMapStatusToErr(0x18u) == 5u);
        CHECK(pBthpMapStatusToErr(0x1Fu) == 21u);
        CHECK(pBthpMapStatusToErr(0x22u) == 258u);
        CHECK(pBthpMapStatusToErr(0xFEu) == 31u);
    }

    /* 3. BthpInnerRecord and BthpNextRecord across NIL, fixed, var8/16/32, and truncation. */
    {
        static const BYTE stream[] = {
            0x00,                               /* NIL (1B) */
            0x08, 0x42,                         /* uint8 (2B) */
            0x35, 0x03, 0x19, 0x11, 0x01,       /* seq8 len=3 (5B) */
            0x36, 0x00, 0x02, 0x08, 0x99,       /* seq16 len=2 (5B) */
            0x37, 0x00, 0x00, 0x00, 0x01, 0x00  /* seq32 len=1 (6B) */
        };
        const BYTE *end = stream + sizeof(stream);
        BYTE sz_raw[6];
        memset(sz_raw, 0x77, sizeof(sz_raw));
        DWORD *u_sz = (DWORD *)(void *)(sz_raw + 1);
        DWORD sz = 0;

        CHECK(pBthpInnerRecord(stream, end, u_sz) == NULL);
        memcpy(&sz, u_sz, 4);
        CHECK(sz == 0u);
        const BYTE *p1 = pBthpNextRecord(stream, end);
        CHECK(p1 == stream + 1);

        CHECK(pBthpInnerRecord(p1, end, u_sz) == stream + 2);
        memcpy(&sz, u_sz, 4);
        CHECK(sz == 1u);
        const BYTE *p2 = pBthpNextRecord(p1, end);
        CHECK(p2 == stream + 3);

        CHECK(pBthpInnerRecord(p2, end, u_sz) == stream + 5);
        memcpy(&sz, u_sz, 4);
        CHECK(sz == 3u);
        const BYTE *p3 = pBthpNextRecord(p2, end);
        CHECK(p3 == stream + 8);

        CHECK(pBthpInnerRecord(p3, end, u_sz) == stream + 11);
        memcpy(&sz, u_sz, 4);
        CHECK(sz == 2u);
        const BYTE *p4 = pBthpNextRecord(p3, end);
        CHECK(p4 == stream + 13);

        CHECK(pBthpInnerRecord(p4, end, u_sz) == stream + 18);
        memcpy(&sz, u_sz, 4);
        CHECK(sz == 1u);
        CHECK(pBthpNextRecord(p4, end) == end);
        CHECK(sz_raw[0] == 0x77u && sz_raw[5] == 0x77u);

        /* Truncation rejected cleanly. */
        CHECK(pBthpInnerRecord(p4, end - 1, u_sz) == NULL);
        CHECK(pBthpNextRecord(p4, end - 1) == NULL);
        CHECK(pBthpInnerRecord(stream, end, NULL) == NULL);
    }

    /* 4. SDP service record cursors: ClassId, BrowseGroup, ProfileDescriptor, ProtocolStack/Entry. */
    {
        static const BYTE raw[65] = {
            /* 0..10: ClassIdList SEQ [UUID16(0x1101), UUID32(0x00001200)] */
            0x35, 0x08, 0x19, 0x11, 0x01, 0x1A, 0x00, 0x00, 0x12, 0x00,
            /* 10..29: BrowseGroupList SEQ [UUID128(00001002-0000-1000-8000-00805F9B34FB)] */
            0x35, 0x11, 0x1C, 0x00, 0x00, 0x10, 0x02, 0x00, 0x00, 0x10, 0x00,
            0x80, 0x00, 0x00, 0x80, 0x5F, 0x9B, 0x34, 0xFB,
            /* 29..39: ProfileDescriptorList SEQ [SEQ [UUID16(0x1101), UINT16(0x0103)]] */
            0x35, 0x08, 0x35, 0x06, 0x19, 0x11, 0x01, 0x09, 0x01, 0x03,
            /* 39..65: ProtocolDescriptorList ALT [
                 SEQ [SEQ [UUID16(0x0100)], SEQ [UUID16(0x0003), UINT8(5)]],
                 SEQ [SEQ [UUID16(0x0100), UINT16(0x0011)]]
               ] */
            0x3D, 0x18,
            0x35, 0x0C, 0x35, 0x03, 0x19, 0x01, 0x00, 0x35, 0x05, 0x19, 0x00, 0x03, 0x08, 0x05,
            0x35, 0x08, 0x35, 0x06, 0x19, 0x01, 0x00, 0x09, 0x00, 0x11
        };

        /* Place BLUETOOTH_SERVICE_INFO at an odd-byte unaligned offset. */
        BYTE svc_storage[BT_SVC_INFO_SIZE + 4];
        memset(svc_storage, 0x66, sizeof(svc_storage));
        BYTE *svc = svc_storage + 1;
        init_svc_info(
            svc, raw, sizeof(raw),
            BT_VALID_CLASS_ID | BT_VALID_PROTO_LIST | BT_VALID_BROWSE_GROUP | BT_VALID_PROFILE_DESC,
            raw + 0, raw + 39, raw + 10, raw + 29
        );

        BYTE guid_raw[20];
        BYTE expect_guid[16];
        memset(guid_raw, 0xA5, sizeof(guid_raw));

        /* ClassId cursor */
        HANDLE h_cls = pBluetoothFindFirstClassId(svc, guid_raw + 1);
        CHECK(h_cls != NULL);
        make_base_uuid(expect_guid, 0x1101u);
        CHECK(memcmp(guid_raw + 1, expect_guid, 16) == 0);
        CHECK(guid_raw[0] == 0xA5u && guid_raw[17] == 0xA5u);

        CHECK(pBluetoothFindNextClassId(h_cls, guid_raw + 1) == TRUE);
        make_base_uuid(expect_guid, 0x1200u);
        CHECK(memcmp(guid_raw + 1, expect_guid, 16) == 0);

        CHECK(pBluetoothFindNextClassId(h_cls, guid_raw + 1) == FALSE);
        CHECK(GetLastError() == ERROR_NO_MORE_ITEMS);
        /* Wrong close type rejected; matching close succeeds once. */
        CHECK(pBluetoothFindBrowseGroupClose(h_cls) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_HANDLE);
        CHECK(pBluetoothFindClassIdClose(h_cls) == TRUE);
        CHECK(pBluetoothFindClassIdClose(h_cls) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_HANDLE);

        /* BrowseGroup cursor */
        HANDLE h_bg = pBluetoothFindFirstBrowseGroup(svc, guid_raw + 1);
        CHECK(h_bg != NULL);
        make_base_uuid(expect_guid, 0x1002u);
        CHECK(memcmp(guid_raw + 1, expect_guid, 16) == 0);
        CHECK(pBluetoothFindNextBrowseGroup(h_bg, guid_raw + 1) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_DATA);
        CHECK(pBluetoothFindBrowseGroupClose(h_bg) == TRUE);

        /* ProfileDescriptor cursor */
        BYTE prof_raw[BT_PROF_DESC_SIZE + 4];
        memset(prof_raw, 0x5A, sizeof(prof_raw));
        LOCAL_BT_PROFILE_DESC prof;
        memset(&prof, 0, sizeof(prof));
        prof.dwSize = BT_PROF_DESC_SIZE;
        memcpy(prof_raw + 1, &prof, sizeof(prof));

        HANDLE h_prof = pBluetoothFindFirstProfileDescriptor(
            svc, (LOCAL_BT_PROFILE_DESC *)(void *)(prof_raw + 1));
        CHECK(h_prof != NULL);
        memcpy(&prof, prof_raw + 1, sizeof(prof));
        make_base_uuid(expect_guid, 0x1101u);
        CHECK(memcmp(prof.guidProfile, expect_guid, 16) == 0);
        CHECK(prof.dwMajorVersion == 1u && prof.dwMinorVersion == 3u);
        CHECK(prof_raw[0] == 0x5Au && prof_raw[1 + BT_PROF_DESC_SIZE] == 0x5Au);
        CHECK(pBluetoothFindNextProfileDescriptor(
                  h_prof, (LOCAL_BT_PROFILE_DESC *)(void *)(prof_raw + 1)) == FALSE);
        CHECK(pBluetoothFindProfileDescriptorClose(h_prof) == TRUE);

        /* Wrong dwSize and NULL validation */
        prof.dwSize = BT_PROF_DESC_SIZE - 4u;
        CHECK(pBluetoothFindFirstProfileDescriptor(svc, &prof) == NULL);
        CHECK(GetLastError() == ERROR_REVISION_MISMATCH);
        CHECK(pBluetoothFindFirstProfileDescriptor(NULL, &prof) == NULL);
        CHECK(GetLastError() == ERROR_INVALID_HANDLE);

        /* ProtocolDescriptorStack (ALT with 2 stacks) + ProtocolEntry */
        HANDLE h_stack = NULL;
        HANDLE h_pds = pBluetoothFindFirstProtocolDescriptorStack(svc, &h_stack);
        CHECK(h_pds != NULL && h_stack != NULL);

        LOCAL_BT_PROTO_ENTRY entry;
        memset(&entry, 0, sizeof(entry));
        entry.dwSize = BT_PROTO_ENTRY_SIZE;
        HANDLE h_pe = pBluetoothFindFirstProtocolEntry(h_stack, &entry);
        CHECK(h_pe != NULL);
        make_base_uuid(expect_guid, 0x0100u);
        CHECK(memcmp(entry.guidProtocol, expect_guid, 16) == 0);
        CHECK(entry.cbParams == 0u);

        CHECK(pBluetoothFindNextProtocolEntry(h_pe, &entry) == TRUE);
        make_base_uuid(expect_guid, 0x0003u);
        CHECK(memcmp(entry.guidProtocol, expect_guid, 16) == 0);
        CHECK(entry.cbParams == 2u && entry.pParams == raw + 53);
        CHECK(entry.pParams[0] == 0x08u && entry.pParams[1] == 0x05u);
        CHECK(pBluetoothFindNextProtocolEntry(h_pe, &entry) == FALSE);
        CHECK(pBluetoothFindProtocolEntryClose(h_pe) == TRUE);

        /* Advance to 2nd stack in ALT */
        CHECK(pBluetoothFindNextProtocolDescriptorStack(h_pds, &h_stack) == TRUE);
        HANDLE h_pe2 = pBluetoothFindFirstProtocolEntry(h_stack, &entry);
        CHECK(h_pe2 != NULL);
        make_base_uuid(expect_guid, 0x0100u);
        CHECK(memcmp(entry.guidProtocol, expect_guid, 16) == 0);
        CHECK(entry.cbParams == 3u && entry.pParams == raw + 62);
        CHECK(pBluetoothFindProtocolEntryClose(h_pe2) == TRUE);

        CHECK(pBluetoothFindNextProtocolDescriptorStack(h_pds, &h_stack) == FALSE);
        CHECK(GetLastError() == ERROR_NO_MORE_ITEMS);
        CHECK(pBluetoothFindProtocolDescriptorStackClose(h_pds) == TRUE);

        /* Closing stack finder invalidates h_stack. */
        CHECK(pBluetoothFindFirstProtocolEntry(h_stack, &entry) == NULL);
        CHECK(GetLastError() == ERROR_INVALID_HANDLE);

        /* Single SEQUENCE protocol descriptor list yields exactly 1 stack. */
        init_svc_info(svc, raw, sizeof(raw), BT_VALID_PROTO_LIST, NULL, raw + 41, NULL, NULL);
        HANDLE h_pds_seq = pBluetoothFindFirstProtocolDescriptorStack(svc, &h_stack);
        CHECK(h_pds_seq != NULL && h_stack != NULL);
        CHECK(pBluetoothFindNextProtocolDescriptorStack(h_pds_seq, &h_stack) == FALSE);
        CHECK(GetLastError() == ERROR_NO_MORE_ITEMS);
        CHECK(pBluetoothFindProtocolDescriptorStackClose(h_pds_seq) == TRUE);
    }

    /* 5. BthpCheckForUnsupportedGuid & ShouldForceAuthentication (guest-local HKLM). */
    {
        BYTE test_guid_raw[20];
        static const BYTE test_guid[16] = {
            0x78, 0x56, 0x34, 0x12, 0xBC, 0x9A, 0xF0, 0xDE,
            0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88
        };
        memcpy(test_guid_raw + 1, test_guid, 16);

        CHECK(pBthpCheckForUnsupportedGuid(NULL) == FALSE);
        CHECK(pBthpCheckForUnsupportedGuid(test_guid_raw + 1) == FALSE);

        HKEY hk_unsup = NULL;
        CHECK(pRegCreateKeyExW(
                  HKEY_LOCAL_MACHINE,
                  L"System\\CurrentControlSet\\Services\\BTHPORT\\Parameters\\Unsupported",
                  0, NULL, 0, KEY_ALL_ACCESS, NULL, &hk_unsup, NULL) == ERROR_SUCCESS);
        static const WCHAR guid_val[] = L"{12345678-9abc-def0-1122-334455667788}";
        /* Non-DWORD value returns FALSE; REG_DWORD returns TRUE. */
        static const WCHAR str_val[] = L"1";
        CHECK(pRegSetValueExW(hk_unsup, guid_val, 0, REG_SZ, (const BYTE *)str_val, sizeof(str_val)) ==
              ERROR_SUCCESS);
        CHECK(pBthpCheckForUnsupportedGuid(test_guid_raw + 1) == FALSE);
        DWORD one = 1u;
        CHECK(pRegSetValueExW(hk_unsup, guid_val, 0, REG_DWORD, (const BYTE *)&one, sizeof(one)) ==
              ERROR_SUCCESS);
        CHECK(pBthpCheckForUnsupportedGuid(test_guid_raw + 1) == TRUE);
        CHECK(pRegDeleteValueW(hk_unsup, guid_val) == ERROR_SUCCESS);
        CHECK(pRegCloseKey(hk_unsup) == ERROR_SUCCESS);
        CHECK(pBthpCheckForUnsupportedGuid(test_guid_raw + 1) == FALSE);

        /* ShouldForceAuthentication: CoD major=5 (Peripheral), minor bit 4 (Keyboard) = 0x540. */
        BYTE dev_raw[BT_DEV_INFO_SIZE + 4];
        memset(dev_raw, 0, sizeof(dev_raw));
        BYTE *dev = dev_raw + 1;
        write_u32_le(dev + 0x00, BT_DEV_INFO_SIZE);
        write_u32_le(dev + 0x10, 0x00000540u);
        CHECK(pShouldForceAuthentication(NULL) == FALSE);
        CHECK(pShouldForceAuthentication(dev) == TRUE);
        write_u32_le(dev + 0x10, 0x00000580u); /* Mouse */
        CHECK(pShouldForceAuthentication(dev) == FALSE);
        write_u32_le(dev + 0x10, 0x00000540u);

        HKEY hk_params = NULL;
        CHECK(pRegCreateKeyExW(
                  HKEY_LOCAL_MACHINE,
                  L"SYSTEM\\CurrentControlSet\\Services\\BTHPORT\\Parameters",
                  0, NULL, 0, KEY_ALL_ACCESS, NULL, &hk_params, NULL) == ERROR_SUCCESS);
        CHECK(pRegSetValueExW(
                  hk_params, L"DisableForceAuthentication", 0, REG_DWORD,
                  (const BYTE *)&one, sizeof(one)) == ERROR_SUCCESS);
        CHECK(pShouldForceAuthentication(dev) == FALSE);
        CHECK(pRegDeleteValueW(hk_params, L"DisableForceAuthentication") == ERROR_SUCCESS);
        CHECK(pRegCloseKey(hk_params) == ERROR_SUCCESS);
        CHECK(pShouldForceAuthentication(dev) == TRUE);
    }

    /* 6. BthpRegisterForAuthentication: callback validation + unregister/DllCanUnloadNow lifecycle. */
    {
        LOCAL_BTHP_AUTH_PARAMS params;
        params.dwSize = sizeof(params);
        params.isLegacy = 0u;
        params.authMethodMask = 7u;
        params.flags = 0x4000u;
        params.ioCapability = 1u;
        params.authRequirements = 0xFFu;

        BYTE handle_raw[12];
        memset(handle_raw, 0xA5, sizeof(handle_raw));
        HANDLE *u_handle = (HANDLE *)(void *)(handle_raw + 1);

        /* Reject bad flags, missing callbacks, and non-executable stack callback. */
        LOCAL_BTHP_AUTH_PARAMS bad_params = params;
        bad_params.flags = 0u;
        CHECK(pBthpRegisterForAuthentication(
                  NULL, u_handle, NULL, (const void *)guest_auth_cb_ex, NULL, NULL, &bad_params) ==
              ERROR_INVALID_PARAMETER);
        CHECK(pBthpRegisterForAuthentication(
                  NULL, u_handle, NULL, NULL, NULL, NULL, &params) ==
              ERROR_INVALID_PARAMETER);
        BYTE not_code[8] = { 0xC3 };
        CHECK(pBthpRegisterForAuthentication(
                  NULL, u_handle, NULL, (const void *)not_code, NULL, NULL, &params) ==
              ERROR_INVALID_PARAMETER);

        /* Register Ex callback with odd-aligned address and handle output. */
        BYTE bth_addr_raw[10];
        UINT64 addr_val = 0x001122334455ULL;
        memcpy(bth_addr_raw + 1, &addr_val, sizeof(addr_val));
        CHECK(pBthpRegisterForAuthentication(
                  (const UINT64 *)(const void *)(bth_addr_raw + 1),
                  u_handle,
                  NULL,
                  (const void *)guest_auth_cb_ex,
                  NULL,
                  (void *)0x1234,
                  &params) == ERROR_SUCCESS);
        HANDLE h1 = NULL;
        memcpy(&h1, u_handle, sizeof(h1));
        CHECK(h1 != NULL && handle_raw[0] == 0xA5u && handle_raw[9] == 0xA5u);
        CHECK(pDllCanUnloadNow() == S_FALSE);

        /* Register legacy callback. */
        params.isLegacy = 1u;
        HANDLE h2 = NULL;
        CHECK(pBthpRegisterForAuthentication(
                  NULL, &h2, (const void *)guest_auth_cb_legacy, NULL, NULL, NULL, &params) ==
              ERROR_SUCCESS);
        CHECK(h2 != NULL && h2 != h1);

        CHECK(pBluetoothUnregisterAuthentication(h1) == TRUE);
        CHECK(pBluetoothUnregisterAuthentication(h1) == FALSE);
        CHECK(GetLastError() == ERROR_INVALID_HANDLE);
        CHECK(pDllCanUnloadNow() == S_FALSE);
        CHECK(pBluetoothUnregisterAuthentication(h2) == TRUE);
        CHECK(pDllCanUnloadNow() == S_OK);
    }

    /* Other Bluetooth operations resolve independently of address conversion. */
    {
        static const char *const withheld[] = {
            "BluetoothDisconnectDevice",
            "BluetoothGATTRegisterEvent",
            "BluetoothFindFirstService",
            "InstallIncomingComPort"
        };
        for (size_t i = 0; i < sizeof(withheld) / sizeof(withheld[0]); i++) {
            FARPROC fp = GetProcAddress(bt, withheld[i]);
            CHECK(fp != NULL);
            CHECK((void *)fp != (void *)pBluetoothAddressToString);
        }
    }

    CHECK(FreeLibrary(adv));
    CHECK(FreeLibrary(bt));
    puts("PASS zero_bt53");
    return 0;
}
