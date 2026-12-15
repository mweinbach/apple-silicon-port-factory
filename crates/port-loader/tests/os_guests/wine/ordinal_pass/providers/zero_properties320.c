// Win64 guest test for win32u WDDM per-process properties syscalls:
//   - NtDxgkSetProperties (const D3DKMT_PROPERTIES *, 40 B read-only packet)
//   - NtDxgkGetProperties (const D3DKMT_PROPERTIES *, 40 B read-only packet)
// Verified against Windows 11 dxgkrnl.sys (RVA 0x286350 / 0x287190,
// Type 0 RVA 0x28627c, Type 1 RVA 0x1c353c, Type 2 RVA 0x287f94,
// Type 3 RVA 0x1c3264, Type 4 RVA 0x287ac0, Type 5 RVA 0x1c3474).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

typedef LONG (WINAPI *KmtConstFn)(const void *);

#define PAGE_STRIDE              0x4000u
#define STATUS_OK                ((LONG)0x00000000)
#define INVALID_PARAM_ST         ((LONG)0xc000000d)
#define ACCESS_DENIED_ST         ((LONG)0xc0000022)
#define NOT_SUPPORTED_ST         ((LONG)0xc00000bb)
#define ALREADY_INITIALIZED_ST   ((LONG)0xc0000510)

#define PROP_TYPE_0              0u
#define PROP_TYPE_1              1u
#define PROP_TYPE_2              2u
#define PROP_TYPE_DURATION_PLANE 3u
#define PROP_TYPE_STATS_DWM2     4u
#define PROP_TYPE_BOOST_VSYNC    5u

#define PROP_PKT_SIZE            0x28u
#define PROP_SIZE_16             0x10u
#define PROP_SIZE_32             0x20u
#define PROP_SIZE_88             0x58u
#define DWM2_MIN_CBSIZE          0x50u
#define WRITE_ONCE_FLAG_OFF      0x0cu

#define GET(mod, ty, var, sym) ty var = (ty)(void *)GetProcAddress(mod, #sym); CHECK(var != NULL)

typedef struct {
    UINT32 Type;
    UINT32 PropertyDataSize;
    UINT64 Flags;
    void *pPropertyData;
    UINT64 Reserved0;
    UINT64 Reserved1;
} D3dkmtPropertiesDesc;

_Static_assert(sizeof(D3dkmtPropertiesDesc) == PROP_PKT_SIZE, "D3DKMT_PROPERTIES size");
_Static_assert(offsetof(D3dkmtPropertiesDesc, Type) == 0, "Type offset");
_Static_assert(offsetof(D3dkmtPropertiesDesc, PropertyDataSize) == 4, "PropertyDataSize offset");
_Static_assert(offsetof(D3dkmtPropertiesDesc, Flags) == 8, "Flags offset");
_Static_assert(offsetof(D3dkmtPropertiesDesc, pPropertyData) == 16, "pPropertyData offset");
_Static_assert(offsetof(D3dkmtPropertiesDesc, Reserved0) == 24, "Reserved0 offset");
_Static_assert(offsetof(D3dkmtPropertiesDesc, Reserved1) == 32, "Reserved1 offset");

static void pack_packet(
    void *dst,
    UINT32 type,
    UINT32 size,
    UINT64 flags,
    const void *data,
    UINT64 reserved0,
    UINT64 reserved1
) {
    D3dkmtPropertiesDesc pkt;
    pkt.Type = type;
    pkt.PropertyDataSize = size;
    pkt.Flags = flags;
    pkt.pPropertyData = (void *)(uintptr_t)data;
    pkt.Reserved0 = reserved0;
    pkt.Reserved1 = reserved1;
    memcpy(dst, &pkt, sizeof(pkt));
}

static int call_unaligned(
    KmtConstFn fn,
    UINT32 type,
    UINT32 size,
    UINT64 flags,
    const void *data,
    LONG *status_out
) {
    BYTE raw[PROP_PKT_SIZE + 2];
    memset(raw, 0x5a, sizeof(raw));
    pack_packet(
        raw + 1,
        type,
        size,
        flags,
        data,
        0x1122334455667788ull,
        0x99aabbccddeeff00ull
    );
    *status_out = fn(raw + 1);
    CHECK(raw[0] == 0x5a && raw[PROP_PKT_SIZE + 1] == 0x5a);
    return 0;
}

static int all_bytes_eq(const BYTE *buf, size_t len, BYTE expected) {
    for (size_t i = 0; i < len; i++) {
        if (buf[i] != expected) {
            return 0;
        }
    }
    return 1;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));

    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    CHECK(win32u != NULL && is_port_builtin(win32u));

    GET(win32u, KmtConstFn, set_props, NtDxgkSetProperties);
    GET(win32u, KmtConstFn, get_props, NtDxgkGetProperties);

    // Prepare two 32 KiB (2 x 16 KiB) regions:
    //   ro_pages: page 0 -> PAGE_READONLY, page 1 (+0x4000) -> PAGE_NOACCESS
    //   rw_pages: page 0 -> PAGE_READWRITE, page 1 (+0x4000) -> PAGE_NOACCESS
    BYTE *ro_pages = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    BYTE *rw_pages = (BYTE *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_pages != NULL && rw_pages != NULL);

    BYTE *ro_guard = ro_pages + PAGE_STRIDE;
    BYTE *rw_guard = rw_pages + PAGE_STRIDE;

    BYTE *ro_data16 = ro_pages + (PAGE_STRIDE - PROP_SIZE_16);
    BYTE *ro_data16_straddle = ro_pages + (PAGE_STRIDE - PROP_SIZE_16 + 1);
    BYTE *ro_data32 = ro_pages + (PAGE_STRIDE - PROP_SIZE_32);
    BYTE *ro_data32_straddle = ro_pages + (PAGE_STRIDE - PROP_SIZE_32 + 1);
    BYTE *ro_data88 = ro_pages + (PAGE_STRIDE - PROP_SIZE_88);
    BYTE *ro_pkt_set = ro_pages + (PAGE_STRIDE - PROP_PKT_SIZE);
    BYTE *ro_pkt_straddle = ro_pages + (PAGE_STRIDE - PROP_PKT_SIZE + 1);
    BYTE *ro_pkt_get = ro_pages + 0x100;
    BYTE *ro_t1_payload = ro_pages + 0x200;

    BYTE *rw_data16 = rw_pages + (PAGE_STRIDE - PROP_SIZE_16);
    BYTE *rw_data16_straddle = rw_pages + (PAGE_STRIDE - PROP_SIZE_16 + 1);
    BYTE *rw_data32 = rw_pages + (PAGE_STRIDE - PROP_SIZE_32);
    BYTE *rw_data32_straddle = rw_pages + (PAGE_STRIDE - PROP_SIZE_32 + 1);
    BYTE *rw_data88 = rw_pages + (PAGE_STRIDE - PROP_SIZE_88);
    BYTE *rw_data88_straddle = rw_pages + (PAGE_STRIDE - PROP_SIZE_88 + 1);

    // Populate read-only boundary payloads before flipping ro_pages page 0 to PAGE_READONLY.
    const BYTE t1_input[PROP_SIZE_16] = {
        0x10, 0x21, 0x32, 0x43, 0x54, 0x65, 0x76, 0x87,
        0x98, 0xa9, 0xba, 0xcb, 0x42, 0xdc, 0xed, 0xfe
    };
    BYTE t1_expected[PROP_SIZE_16];
    memcpy(t1_expected, t1_input, PROP_SIZE_16);
    t1_expected[WRITE_ONCE_FLAG_OFF] = 1;
    memcpy(ro_t1_payload, t1_input, PROP_SIZE_16);

    // Put valid cbSize = 0x50 at ro_data88 + 8 for READONLY Type 4 Get test.
    UINT32 min_cb = DWM2_MIN_CBSIZE;
    memcpy(ro_data88 + 8, &min_cb, sizeof(min_cb));

    // Place 40 B SetProperties(Type 1) packet right at PAGE_STRIDE - 40.
    // Its trailing 16 B (Reserved0/Reserved1) sit at ro_data16 and serve as
    // the exact 16 B read-only boundary payload for Type 2 below.
    const UINT64 t2_lo = 0x8877665544332211ull;
    const UINT64 t2_hi = 0xff00eeddccbbaa99ull;
    BYTE t2_expected[PROP_SIZE_16];
    memcpy(t2_expected, &t2_lo, 8);
    memcpy(t2_expected + 8, &t2_hi, 8);
    t2_expected[WRITE_ONCE_FLAG_OFF] = 1;

    pack_packet(ro_pkt_set, PROP_TYPE_1, 64u, 0ull, ro_t1_payload, t2_lo, t2_hi);
    pack_packet(ro_pkt_get, PROP_TYPE_1, 64u, 0ull, rw_data16, 0ull, 0ull);

    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_pages, PAGE_STRIDE, PAGE_READONLY, &old_prot) != 0);
    CHECK(VirtualProtect(ro_guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot) != 0);
    CHECK(VirtualProtect(rw_guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot) != 0);

    SetLastError(0x3200u);
    LONG st = 0;

    // 1. Packet pointer validation: NULL, low, guard page, and straddling 40 B packet.
    CHECK(set_props(NULL) == INVALID_PARAM_ST);
    CHECK(get_props(NULL) == INVALID_PARAM_ST);
    CHECK(set_props((const void *)(uintptr_t)0x1000u) == INVALID_PARAM_ST);
    CHECK(get_props((const void *)(uintptr_t)0x1000u) == INVALID_PARAM_ST);
    CHECK(set_props(ro_guard) == INVALID_PARAM_ST);
    CHECK(get_props(ro_guard) == INVALID_PARAM_ST);
    CHECK(set_props(ro_pkt_straddle) == INVALID_PARAM_ST);
    CHECK(get_props(ro_pkt_straddle) == INVALID_PARAM_ST);
    CHECK(GetLastError() == 0x3200u);

    // 2. Field validation: NULL data, zero/undersized sizes, flags asymmetry, unknown types.
    BYTE buf_raw[PROP_SIZE_88 + 2];
    memset(buf_raw, 0x5a, sizeof(buf_raw));
    BYTE *buf = buf_raw + 1;
    memset(buf, 0xc3, PROP_SIZE_88);

    CHECK(call_unaligned(set_props, PROP_TYPE_0, PROP_SIZE_16, 0ull, NULL, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    CHECK(call_unaligned(get_props, PROP_TYPE_0, PROP_SIZE_16, 0ull, NULL, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    CHECK(call_unaligned(set_props, PROP_TYPE_0, 0u, 0ull, buf, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    CHECK(call_unaligned(get_props, PROP_TYPE_0, 0u, 0ull, buf, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    CHECK(call_unaligned(set_props, PROP_TYPE_0, 15u, 0ull, buf, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    CHECK(call_unaligned(get_props, PROP_TYPE_0, 15u, 0ull, buf, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    CHECK(call_unaligned(set_props, PROP_TYPE_1, 15u, 0ull, buf, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    CHECK(call_unaligned(get_props, PROP_TYPE_1, 15u, 0ull, buf, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    CHECK(call_unaligned(set_props, PROP_TYPE_2, 15u, 0ull, buf, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    CHECK(call_unaligned(get_props, PROP_TYPE_2, 15u, 0ull, buf, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    CHECK(call_unaligned(set_props, PROP_TYPE_DURATION_PLANE, 31u, 0ull, buf, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    CHECK(call_unaligned(get_props, PROP_TYPE_DURATION_PLANE, 31u, 0ull, buf, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    CHECK(call_unaligned(get_props, PROP_TYPE_STATS_DWM2, PROP_SIZE_88 - 1u, 0ull, buf, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    CHECK(call_unaligned(set_props, PROP_TYPE_BOOST_VSYNC, 15u, 0ull, buf, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    CHECK(call_unaligned(get_props, PROP_TYPE_BOOST_VSYNC, 15u, 0ull, buf, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);

    // Flags asymmetry: Set checks full 64-bit Flags (RVA 0x2863cc); Get checks 32-bit Flags (RVA 0x287220).
    CHECK(call_unaligned(set_props, PROP_TYPE_0, PROP_SIZE_16, 1ull, buf, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    CHECK(call_unaligned(set_props, PROP_TYPE_0, PROP_SIZE_16, 1ull << 32, buf, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    CHECK(call_unaligned(get_props, PROP_TYPE_0, PROP_SIZE_16, 1ull, buf, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);

    buf[0] = 0xa5;
    CHECK(call_unaligned(get_props, PROP_TYPE_0, PROP_SIZE_16, 0xfeedfaceull << 32, buf, &st) == 0);
    CHECK(st == STATUS_OK);
    CHECK(buf[0] == 0);
    CHECK(all_bytes_eq(buf + 1, 15u, 0xc3));

    // Set on Type 4 and unknown property types fail with STATUS_INVALID_PARAMETER.
    CHECK(call_unaligned(set_props, PROP_TYPE_STATS_DWM2, PROP_SIZE_88, 0ull, buf, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    CHECK(call_unaligned(set_props, 6u, PROP_SIZE_16, 0ull, buf, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    CHECK(call_unaligned(get_props, 6u, PROP_SIZE_16, 0ull, buf, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    CHECK(call_unaligned(set_props, 0xffffffffu, PROP_SIZE_16, 0ull, buf, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    CHECK(call_unaligned(get_props, 0xffffffffu, PROP_SIZE_16, 0ull, buf, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    CHECK(GetLastError() == 0x3200u);

    // 3. Type 0 (RVA 0x28627c): Set(0) keeps value 0 & writable; Set(nonzero) latches 1.
    memset(buf, 0xc3, 32u);
    buf[0] = 0;
    CHECK(call_unaligned(set_props, PROP_TYPE_0, PROP_SIZE_16, 0ull, buf, &st) == 0);
    CHECK(st == STATUS_OK);
    buf[0] = 0xa5;
    CHECK(call_unaligned(get_props, PROP_TYPE_0, 32u, 0ull, buf, &st) == 0);
    CHECK(st == STATUS_OK);
    CHECK(buf[0] == 0);
    CHECK(all_bytes_eq(buf + 1, 31u, 0xc3));

    // Repeat Set(0) succeeds while still 0.
    buf[0] = 0;
    CHECK(call_unaligned(set_props, PROP_TYPE_0, PROP_SIZE_16, 0ull, buf, &st) == 0);
    CHECK(st == STATUS_OK);

    // Non-zero byte normalizes to 1 and latches.
    buf[0] = 0x7f;
    CHECK(call_unaligned(set_props, PROP_TYPE_0, PROP_SIZE_16, 0ull, buf, &st) == 0);
    CHECK(st == STATUS_OK);
    buf[0] = 0x00;
    CHECK(call_unaligned(get_props, PROP_TYPE_0, PROP_SIZE_16, 0ull, buf, &st) == 0);
    CHECK(st == STATUS_OK);
    CHECK(buf[0] == 1);
    CHECK(all_bytes_eq(buf + 1, 15u, 0xc3));

    // Subsequent Set(0) / Set(1) return STATUS_ALREADY_INITIALIZED; probe precedes ALREADY_INITIALIZED.
    CHECK(call_unaligned(set_props, PROP_TYPE_0, PROP_SIZE_16, 0ull, ro_guard, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    buf[0] = 0;
    CHECK(call_unaligned(set_props, PROP_TYPE_0, PROP_SIZE_16, 0ull, buf, &st) == 0);
    CHECK(st == ALREADY_INITIALIZED_ST);
    buf[0] = 1;
    CHECK(call_unaligned(set_props, PROP_TYPE_0, PROP_SIZE_16, 0ull, buf, &st) == 0);
    CHECK(st == ALREADY_INITIALIZED_ST);
    CHECK(GetLastError() == 0x3200u);

    // 4. Type 1 (RVA 0x1c353c) and Type 2 (RVA 0x287f94): initial all-zeros, independent
    //    write-once 16 B slots with byte 12 forced to 1, verified across 16 KiB guard boundaries.
    memset(buf, 0xe7, 32u);
    CHECK(call_unaligned(get_props, PROP_TYPE_1, 32u, 0ull, buf, &st) == 0);
    CHECK(st == STATUS_OK);
    CHECK(all_bytes_eq(buf, PROP_SIZE_16, 0x00));
    CHECK(all_bytes_eq(buf + PROP_SIZE_16, PROP_SIZE_16, 0xe7));

    memset(buf, 0xd1, 32u);
    CHECK(call_unaligned(get_props, PROP_TYPE_2, 32u, 0ull, buf, &st) == 0);
    CHECK(st == STATUS_OK);
    CHECK(all_bytes_eq(buf, PROP_SIZE_16, 0x00));
    CHECK(all_bytes_eq(buf + PROP_SIZE_16, PROP_SIZE_16, 0xd1));

    // Exact 40 B PAGE_READONLY packet at PAGE_STRIDE - 40 sets Type 1 (byte 12: 0x42 -> 0x01).
    CHECK(set_props(ro_pkt_set) == STATUS_OK);
    // PAGE_READONLY Get packet with oversized PropertyDataSize=64 writes exact trailing 16 B of rw_pages.
    memset(rw_data16, 0xaa, PROP_SIZE_16);
    CHECK(get_props(ro_pkt_get) == STATUS_OK);
    CHECK(memcmp(rw_data16, t1_expected, PROP_SIZE_16) == 0);

    // Type 2 must still be untouched all-zeros after Type 1 is latched.
    memset(buf, 0xbb, PROP_SIZE_16);
    CHECK(call_unaligned(get_props, PROP_TYPE_2, PROP_SIZE_16, 0ull, buf, &st) == 0);
    CHECK(st == STATUS_OK);
    CHECK(all_bytes_eq(buf, PROP_SIZE_16, 0x00));

    // GetProperties rejects PAGE_READONLY and guard-straddling output buffers.
    CHECK(call_unaligned(get_props, PROP_TYPE_1, PROP_SIZE_16, 0ull, ro_data16, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    CHECK(call_unaligned(get_props, PROP_TYPE_1, PROP_SIZE_16, 0ull, rw_data16_straddle, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    CHECK(call_unaligned(get_props, PROP_TYPE_1, PROP_SIZE_16, 0ull, rw_guard, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);

    // Repeat Set on Type 1 fails with ALREADY_INITIALIZED without mutating stored bytes.
    memset(buf, 0x55, PROP_SIZE_16);
    CHECK(call_unaligned(set_props, PROP_TYPE_1, PROP_SIZE_16, 0ull, buf, &st) == 0);
    CHECK(st == ALREADY_INITIALIZED_ST);
    CHECK(call_unaligned(get_props, PROP_TYPE_1, PROP_SIZE_16, 0ull, buf, &st) == 0);
    CHECK(st == STATUS_OK);
    CHECK(memcmp(buf, t1_expected, PROP_SIZE_16) == 0);

    // Type 2 from exact trailing 16 B of PAGE_READONLY with oversized PropertyDataSize=64.
    CHECK(call_unaligned(set_props, PROP_TYPE_2, 64u, 0ull, ro_data16_straddle, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    CHECK(call_unaligned(set_props, PROP_TYPE_2, 64u, 0ull, ro_guard, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    CHECK(call_unaligned(set_props, PROP_TYPE_2, 64u, 0ull, ro_data16, &st) == 0);
    CHECK(st == STATUS_OK);
    memset(rw_data16, 0xcc, PROP_SIZE_16);
    CHECK(call_unaligned(get_props, PROP_TYPE_2, 64u, 0ull, rw_data16, &st) == 0);
    CHECK(st == STATUS_OK);
    CHECK(memcmp(rw_data16, t2_expected, PROP_SIZE_16) == 0);

    // Already-initialized Type 2 probes guard page before ALREADY_INITIALIZED.
    CHECK(call_unaligned(set_props, PROP_TYPE_2, PROP_SIZE_16, 0ull, ro_data16_straddle, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    CHECK(call_unaligned(set_props, PROP_TYPE_2, PROP_SIZE_16, 0ull, ro_data16, &st) == 0);
    CHECK(st == ALREADY_INITIALIZED_ST);
    CHECK(GetLastError() == 0x3200u);

    // 5. Type 3 (RVA 0x1c3264): DWM/DRT process gate returns STATUS_ACCESS_DENIED after 32 B probe.
    memset(rw_data32, 0x33, PROP_SIZE_32);
    CHECK(call_unaligned(set_props, PROP_TYPE_DURATION_PLANE, 64u, 0ull, ro_data32_straddle, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    CHECK(call_unaligned(set_props, PROP_TYPE_DURATION_PLANE, 64u, 0ull, ro_data32, &st) == 0);
    CHECK(st == ACCESS_DENIED_ST);
    CHECK(call_unaligned(get_props, PROP_TYPE_DURATION_PLANE, 64u, 0ull, ro_data32, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    CHECK(call_unaligned(get_props, PROP_TYPE_DURATION_PLANE, 64u, 0ull, rw_data32_straddle, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    CHECK(call_unaligned(get_props, PROP_TYPE_DURATION_PLANE, 64u, 0ull, rw_data32, &st) == 0);
    CHECK(st == ACCESS_DENIED_ST);
    CHECK(all_bytes_eq(rw_data32, PROP_SIZE_32, 0x33));

    // 6. Type 4 (PresentStatsDwm2, RVA 0x287ac0): Get-only; cbSize < 0x50 -> INVALID,
    //    PAGE_READONLY -> INVALID, valid writable 88 B -> STATUS_NOT_SUPPORTED.
    memset(rw_data88, 0x44, PROP_SIZE_88);
    UINT32 small_cb = DWM2_MIN_CBSIZE - 1u;
    memcpy(rw_data88 + 8, &small_cb, sizeof(small_cb));
    CHECK(call_unaligned(get_props, PROP_TYPE_STATS_DWM2, 0x80u, 0ull, rw_data88, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);

    memcpy(rw_data88 + 8, &min_cb, sizeof(min_cb));
    CHECK(call_unaligned(get_props, PROP_TYPE_STATS_DWM2, 0x80u, 0ull, ro_data88, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    CHECK(call_unaligned(get_props, PROP_TYPE_STATS_DWM2, 0x80u, 0ull, rw_data88_straddle, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    CHECK(call_unaligned(get_props, PROP_TYPE_STATS_DWM2, 0x80u, 0ull, rw_data88, &st) == 0);
    CHECK(st == NOT_SUPPORTED_ST);

    // 7. Type 5 (BoostVsyncEligible, RVA 0x1c3474): starts 0, FALSE rejected with INVALID,
    //    TRUE succeeds idempotently, Get writes byte 0 only.
    memset(buf, 0xb2, 32u);
    CHECK(call_unaligned(get_props, PROP_TYPE_BOOST_VSYNC, 32u, 0ull, buf, &st) == 0);
    CHECK(st == STATUS_OK);
    CHECK(buf[0] == 0);
    CHECK(all_bytes_eq(buf + 1, 31u, 0xb2));

    buf[0] = 0;
    CHECK(call_unaligned(set_props, PROP_TYPE_BOOST_VSYNC, PROP_SIZE_16, 0ull, buf, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    buf[0] = 0x55;
    CHECK(call_unaligned(set_props, PROP_TYPE_BOOST_VSYNC, PROP_SIZE_16, 0ull, buf, &st) == 0);
    CHECK(st == STATUS_OK);
    buf[0] = 0;
    CHECK(call_unaligned(get_props, PROP_TYPE_BOOST_VSYNC, PROP_SIZE_16, 0ull, buf, &st) == 0);
    CHECK(st == STATUS_OK);
    CHECK(buf[0] == 1);
    CHECK(all_bytes_eq(buf + 1, 15u, 0xb2));

    // Repeat TRUE is idempotent; FALSE still returns INVALID and leaves value 1.
    buf[0] = 1;
    CHECK(call_unaligned(set_props, PROP_TYPE_BOOST_VSYNC, PROP_SIZE_16, 0ull, buf, &st) == 0);
    CHECK(st == STATUS_OK);
    buf[0] = 0;
    CHECK(call_unaligned(set_props, PROP_TYPE_BOOST_VSYNC, PROP_SIZE_16, 0ull, buf, &st) == 0);
    CHECK(st == INVALID_PARAM_ST);
    CHECK(call_unaligned(get_props, PROP_TYPE_BOOST_VSYNC, PROP_SIZE_16, 0ull, buf, &st) == 0);
    CHECK(st == STATUS_OK);
    CHECK(buf[0] == 1);

    CHECK(buf_raw[0] == 0x5a && buf_raw[PROP_SIZE_88 + 1] == 0x5a);
    CHECK(GetLastError() == 0x3200u);

    CHECK(VirtualFree(ro_pages, 0, MEM_RELEASE) != 0);
    CHECK(VirtualFree(rw_pages, 0, MEM_RELEASE) != 0);

    puts("PASS zero_properties320");
    return 0;
}
