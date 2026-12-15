// Dynamic Win64 guest verification for verified raw-only generic HID injection
// (crates/win32-rt/src/user32/input/generic309.rs):
//   - win32u!NtUserInitializeGenericHidInjection (win32kbase.sys 0x190760)
//   - win32u!NtUserInjectGenericHidInput         (win32kbase.sys 0x0e8de0)
//   - user32!InitializeGenericHidInjection       (user32.dll 0x73c60 forwarder)
//   - user32!InjectGenericHidInput               (user32.dll 0x73ca0 forwarder)
//
// Exercises checked guest memory (NULL, misaligned, PAGE_NOACCESS, PAGE_READONLY,
// PAGE_GUARD straddle, odd-aligned out-handle with guard sentinels), 0x40-byte
// info field restrictions, real HID report descriptor parsing (vendor-defined
// with/without Report ID, non-vendor Digitizer/Mouse rejection, malformed and
// output-only rejection), exact InputReportByteLength enforcement, guest-local
// RIM_TYPEHID WM_INPUT delivery with handle identity, cross-thread BlockInput
// enforcement, and NtUserRemoveInjectionDevice / DestroySyntheticPointerDevice
// teardown.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <string.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#define PAGE_STRIDE 0x4000u

#ifndef ERROR_ACCESS_DENIED
#define ERROR_ACCESS_DENIED 5u
#endif
#ifndef ERROR_INVALID_HANDLE
#define ERROR_INVALID_HANDLE 6u
#endif
#ifndef ERROR_NOT_ENOUGH_MEMORY
#define ERROR_NOT_ENOUGH_MEMORY 8u
#endif
#ifndef ERROR_NOT_SUPPORTED
#define ERROR_NOT_SUPPORTED 50u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS 998u
#endif

#define GEN_INFO_SIZE       0x40u
#define GEN_DESC_PTR_OFF    0x20u
#define GEN_DESC_LEN_OFF    0x28u

#define GEN_WM_INPUT        0x00FFu
#define GEN_RIDEV_REMOVE    0x00000001u
#define GEN_RIDEV_INPUTSINK 0x00000100u
#define GEN_RID_INPUT       0x10000003u
#define GEN_RIM_TYPEHID     2u
#define GEN_RAWHDR_SIZE     24u

typedef struct {
    USHORT usUsagePage;
    USHORT usUsage;
    DWORD  dwFlags;
    HWND   hwndTarget;
} GenRawInputDevice;

_Static_assert(sizeof(GenRawInputDevice) == 16, "raw input device size");
_Static_assert(sizeof(HANDLE) == 8, "win64 handle size");

typedef BOOL    (WINAPI *PFN_InitGenericHid)(const void *, HANDLE *);
typedef BOOL    (WINAPI *PFN_InjectGenericHid)(HANDLE, const void *, UINT32);
typedef BOOL    (WINAPI *PFN_RemoveInjDevice)(HANDLE);
typedef void    (WINAPI *PFN_DestroySynthPtr)(HANDLE);
typedef BOOL    (WINAPI *PFN_BlockInput)(BOOL);
typedef BOOL    (WINAPI *PFN_RegisterRawInputDevices)(const void *, UINT, UINT);
typedef UINT    (WINAPI *PFN_GetRawInputData)(HANDLE, UINT, LPVOID, PUINT, UINT);
typedef ATOM    (WINAPI *PFN_RegisterClassExW)(const WNDCLASSEXW *);
typedef BOOL    (WINAPI *PFN_UnregisterClassW)(LPCWSTR, HINSTANCE);
typedef HWND    (WINAPI *PFN_CreateWindowExW)(
    DWORD, LPCWSTR, LPCWSTR, DWORD, int, int, int, int, HWND, HMENU, HINSTANCE, LPVOID);
typedef BOOL    (WINAPI *PFN_DestroyWindow)(HWND);
typedef BOOL    (WINAPI *PFN_PeekMessageW)(LPMSG, HWND, UINT, UINT, UINT);
typedef LRESULT (WINAPI *PFN_DefWindowProcW)(HWND, UINT, WPARAM, LPARAM);

static PFN_DefWindowProcW g_def_wndproc = NULL;

static LRESULT CALLBACK gen_wndproc(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    return g_def_wndproc(hwnd, msg, wp, lp);
}

// Vendor-defined page 0xFF00, usage 0x01, 4-byte input payload -> InputReportByteLength = 5.
static _Alignas(4) const uint8_t kVendorDescNoRid[21] = {
    0x06, 0x00, 0xFF, // Usage Page (Vendor 0xFF00)
    0x09, 0x01,       // Usage (0x01)
    0xA1, 0x01,       // Collection (Application)
    0x09, 0x20,       //   Usage (0x20)
    0x15, 0x00,       //   Logical Minimum (0)
    0x26, 0xFF, 0x00, //   Logical Maximum (255)
    0x75, 0x08,       //   Report Size (8)
    0x95, 0x04,       //   Report Count (4)
    0x81, 0x02,       //   Input (Data, Var, Abs)
    0xC0              // End Collection
};

// Vendor-defined page 0xFF42, usage 0x07, Report ID 0x03, 3-byte payload -> InputReportByteLength = 4.
static _Alignas(4) const uint8_t kVendorDescWithRid[23] = {
    0x06, 0x42, 0xFF, // Usage Page (Vendor 0xFF42)
    0x09, 0x07,       // Usage (0x07)
    0xA1, 0x01,       // Collection (Application)
    0x85, 0x03,       //   Report ID (3)
    0x09, 0x30,       //   Usage (0x30)
    0x15, 0x00,       //   Logical Minimum (0)
    0x26, 0xFF, 0x00, //   Logical Maximum (255)
    0x75, 0x08,       //   Report Size (8)
    0x95, 0x03,       //   Report Count (3)
    0x81, 0x02,       //   Input (Data, Var, Abs)
    0xC0              // End Collection
};

// Digitizer Touch Screen (0x0D / 0x04) — rejected as non-vendor pointer device.
static _Alignas(4) const uint8_t kDigitizerDesc[19] = {
    0x05, 0x0D, 0x09, 0x04, 0xA1, 0x01,
    0x09, 0x42, 0x15, 0x00, 0x25, 0x01,
    0x75, 0x01, 0x95, 0x08, 0x81, 0x02,
    0xC0
};

// Generic Desktop Mouse (0x01 / 0x02) — rejected as non-vendor standard HID.
static _Alignas(4) const uint8_t kMouseDesc[19] = {
    0x05, 0x01, 0x09, 0x02, 0xA1, 0x01,
    0x09, 0x30, 0x15, 0x81, 0x25, 0x7F,
    0x75, 0x08, 0x95, 0x02, 0x81, 0x06,
    0xC0
};

// Vendor Output-only (no Input items) — rejected with ERROR_INVALID_PARAMETER.
static _Alignas(4) const uint8_t kVendorOutputOnlyDesc[21] = {
    0x06, 0x00, 0xFF, 0x09, 0x01, 0xA1, 0x01,
    0x09, 0x20, 0x15, 0x00, 0x26, 0xFF, 0x00,
    0x75, 0x08, 0x95, 0x04, 0x91, 0x02, 0xC0
};

static void fill_info(uint8_t info[GEN_INFO_SIZE], const void *desc, uint16_t desc_len) {
    memset(info, 0, GEN_INFO_SIZE);
    uint64_t ptr_val = (uint64_t)(uintptr_t)desc;
    memcpy(info + GEN_DESC_PTR_OFF, &ptr_val, sizeof(ptr_val));
    memcpy(info + GEN_DESC_LEN_OFF, &desc_len, sizeof(desc_len));
}

typedef struct {
    PFN_BlockInput block_input;
    HANDLE         ev_locked;
    HANDLE         ev_release;
    BOOL           lock_ok;
    BOOL           unlock_ok;
} BlockWorkerCtx;

static DWORD WINAPI block_worker_proc(LPVOID arg) {
    BlockWorkerCtx *ctx = (BlockWorkerCtx *)arg;
    ctx->lock_ok = ctx->block_input(TRUE);
    SetEvent(ctx->ev_locked);
    WaitForSingleObject(ctx->ev_release, 10000u);
    ctx->unlock_ok = ctx->block_input(FALSE);
    return 0;
}

int main(void) {
    HMODULE win32u = LoadLibraryA("win32u.dll");
    HMODULE user32 = LoadLibraryA("user32.dll");
    CHECK(win32u != NULL && user32 != NULL);

    BIND(win32u, NtUserInitializeGenericHidInjection, PFN_InitGenericHid);
    BIND(win32u, NtUserInjectGenericHidInput, PFN_InjectGenericHid);
    BIND(win32u, NtUserRemoveInjectionDevice, PFN_RemoveInjDevice);

    HANDLE empty = NULL;
    CHECK(!pNtUserInitializeGenericHidInjection(NULL, &empty));
    CHECK(GetLastError() == ERROR_NOACCESS && empty == NULL);

    BIND(user32, InitializeGenericHidInjection, PFN_InitGenericHid);
    BIND(user32, InjectGenericHidInput, PFN_InjectGenericHid);
    BIND(user32, DestroySyntheticPointerDevice, PFN_DestroySynthPtr);
    BIND(user32, BlockInput, PFN_BlockInput);
    BIND(user32, RegisterRawInputDevices, PFN_RegisterRawInputDevices);
    BIND(user32, GetRawInputData, PFN_GetRawInputData);
    BIND(user32, RegisterClassExW, PFN_RegisterClassExW);
    BIND(user32, UnregisterClassW, PFN_UnregisterClassW);
    BIND(user32, CreateWindowExW, PFN_CreateWindowExW);
    BIND(user32, DestroyWindow, PFN_DestroyWindow);
    BIND(user32, PeekMessageW, PFN_PeekMessageW);
    BIND(user32, DefWindowProcW, PFN_DefWindowProcW);
    g_def_wndproc = pDefWindowProcW;

    // 1. Register guest listener windows for vendor pages 0xFF00/0x01 and 0xFF42/0x07.
    HINSTANCE hinst = GetModuleHandleW(NULL);
    LPCWSTR cls_name = L"ZeroGeneric309WndClass";
    WNDCLASSEXW wc;
    memset(&wc, 0, sizeof(wc));
    wc.cbSize = sizeof(wc);
    wc.lpfnWndProc = gen_wndproc;
    wc.hInstance = hinst;
    wc.lpszClassName = cls_name;
    CHECK(pRegisterClassExW(&wc) != 0);

    HWND hwnd1 = pCreateWindowExW(
        0, cls_name, L"GenHid1", WS_OVERLAPPEDWINDOW,
        10, 10, 120, 120, NULL, NULL, hinst, NULL);
    HWND hwnd2 = pCreateWindowExW(
        0, cls_name, L"GenHid2", WS_OVERLAPPEDWINDOW,
        140, 10, 120, 120, NULL, NULL, hinst, NULL);
    CHECK(hwnd1 != NULL && hwnd2 != NULL);

    GenRawInputDevice rid[2];
    rid[0].usUsagePage = 0xFF00u;
    rid[0].usUsage = 0x01u;
    rid[0].dwFlags = GEN_RIDEV_INPUTSINK;
    rid[0].hwndTarget = hwnd1;
    rid[1].usUsagePage = 0xFF42u;
    rid[1].usUsage = 0x07u;
    rid[1].dwFlags = GEN_RIDEV_INPUTSINK;
    rid[1].hwndTarget = hwnd2;
    CHECK(pRegisterRawInputDevices(rid, 2u, (UINT)sizeof(GenRawInputDevice)) == TRUE);

    // 2. Positive win32u + user32 forwarder creation, odd-aligned out HANDLE, LastError preservation.
    _Alignas(4) uint8_t info1[GEN_INFO_SIZE];
    fill_info(info1, kVendorDescNoRid, (uint16_t)sizeof(kVendorDescNoRid));
    uint8_t out_buf[16];
    memset(out_buf, 0xA5, sizeof(out_buf));
    SetLastError(0x30901111u);
    CHECK(pNtUserInitializeGenericHidInjection(info1, (HANDLE *)(void *)(out_buf + 1)) == TRUE);
    CHECK(GetLastError() == 0x30901111u);
    CHECK(out_buf[0] == 0xA5u && out_buf[9] == 0xA5u);
    uint64_t dev1_u64 = 0;
    memcpy(&dev1_u64, out_buf + 1, sizeof(dev1_u64));
    HANDLE dev1 = (HANDLE)(uintptr_t)dev1_u64;
    CHECK(dev1 != NULL);

    _Alignas(4) uint8_t info2[GEN_INFO_SIZE];
    fill_info(info2, kVendorDescWithRid, (uint16_t)sizeof(kVendorDescWithRid));
    HANDLE dev2 = NULL;
    SetLastError(0x30902222u);
    CHECK(pInitializeGenericHidInjection(info2, &dev2) == TRUE);
    CHECK(GetLastError() == 0x30902222u);
    CHECK(dev2 != NULL && dev2 != dev1);

    // 3. Inject raw HID reports through both win32u and user32 forwarders; verify RIM_TYPEHID WM_INPUT.
    _Alignas(4) uint8_t rep1[5] = { 0x00u, 0x12u, 0x34u, 0x56u, 0x78u };
    SetLastError(0x30903333u);
    CHECK(pNtUserInjectGenericHidInput(dev1, rep1, (UINT32)sizeof(rep1)) == TRUE);
    CHECK(GetLastError() == 0x30903333u);

    MSG m;
    memset(&m, 0, sizeof(m));
    CHECK(pPeekMessageW(&m, hwnd1, GEN_WM_INPUT, GEN_WM_INPUT, PM_REMOVE) == TRUE);
    UINT cb = 0;
    CHECK(pGetRawInputData((HANDLE)m.lParam, GEN_RID_INPUT, NULL, &cb, GEN_RAWHDR_SIZE) == 0u);
    CHECK(cb == GEN_RAWHDR_SIZE + 8u + sizeof(rep1));
    uint8_t raw[64];
    memset(raw, 0, sizeof(raw));
    CHECK(pGetRawInputData((HANDLE)m.lParam, GEN_RID_INPUT, raw, &cb, GEN_RAWHDR_SIZE) == cb);
    uint32_t dw_type = 0, dw_size_hid = 0, dw_count = 0;
    uint64_t h_device = 0;
    memcpy(&dw_type, raw + 0, 4);
    memcpy(&h_device, raw + 8, 8);
    memcpy(&dw_size_hid, raw + 24, 4);
    memcpy(&dw_count, raw + 28, 4);
    CHECK(dw_type == GEN_RIM_TYPEHID);
    CHECK(h_device == (uint64_t)(uintptr_t)dev1);
    CHECK(dw_size_hid == sizeof(rep1));
    CHECK(dw_count == 1u);
    CHECK(memcmp(raw + 32, rep1, sizeof(rep1)) == 0);
    // Unrelated listener must not receive dev1's report.
    CHECK(pPeekMessageW(&m, hwnd2, GEN_WM_INPUT, GEN_WM_INPUT, PM_REMOVE) == FALSE);

    _Alignas(4) uint8_t rep2[4] = { 0x03u, 0xCAu, 0xFEu, 0xBAu };
    SetLastError(0x30904444u);
    CHECK(pInjectGenericHidInput(dev2, rep2, (UINT32)sizeof(rep2)) == TRUE);
    CHECK(GetLastError() == 0x30904444u);
    CHECK(pPeekMessageW(&m, hwnd2, GEN_WM_INPUT, GEN_WM_INPUT, PM_REMOVE) == TRUE);
    cb = 0;
    CHECK(pGetRawInputData((HANDLE)m.lParam, GEN_RID_INPUT, NULL, &cb, GEN_RAWHDR_SIZE) == 0u);
    CHECK(cb == GEN_RAWHDR_SIZE + 8u + sizeof(rep2));
    memset(raw, 0, sizeof(raw));
    CHECK(pGetRawInputData((HANDLE)m.lParam, GEN_RID_INPUT, raw, &cb, GEN_RAWHDR_SIZE) == cb);
    memcpy(&h_device, raw + 8, 8);
    CHECK(h_device == (uint64_t)(uintptr_t)dev2);
    CHECK(memcmp(raw + 32, rep2, sizeof(rep2)) == 0);

    // 4. Cross-thread BlockInput blocks generic HID injection with ERROR_ACCESS_DENIED.
    BlockWorkerCtx bctx;
    memset(&bctx, 0, sizeof(bctx));
    bctx.block_input = pBlockInput;
    bctx.ev_locked = CreateEventW(NULL, TRUE, FALSE, NULL);
    bctx.ev_release = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(bctx.ev_locked != NULL && bctx.ev_release != NULL);
    HANDLE worker = CreateThread(NULL, 0, block_worker_proc, &bctx, 0, NULL);
    CHECK(worker != NULL);
    CHECK(WaitForSingleObject(bctx.ev_locked, 10000u) == WAIT_OBJECT_0);
    CHECK(bctx.lock_ok == TRUE);

    SetLastError(0);
    CHECK(pNtUserInjectGenericHidInput(dev1, rep1, (UINT32)sizeof(rep1)) == FALSE);
    CHECK(GetLastError() == ERROR_ACCESS_DENIED);
    CHECK(pPeekMessageW(&m, hwnd1, GEN_WM_INPUT, GEN_WM_INPUT, PM_REMOVE) == FALSE);

    SetEvent(bctx.ev_release);
    CHECK(WaitForSingleObject(worker, 10000u) == WAIT_OBJECT_0);
    CHECK(bctx.unlock_ok == TRUE);
    CHECK(CloseHandle(worker));
    CHECK(CloseHandle(bctx.ev_release));
    CHECK(CloseHandle(bctx.ev_locked));

    // After unblock, injection works again.
    CHECK(pNtUserInjectGenericHidInput(dev1, rep1, (UINT32)sizeof(rep1)) == TRUE);
    CHECK(pPeekMessageW(&m, hwnd1, GEN_WM_INPUT, GEN_WM_INPUT, PM_REMOVE) == TRUE);

    // 5. Negative memory, field, descriptor, and report checks.
    HANDLE bad_out = NULL;
    CHECK(pNtUserInitializeGenericHidInjection(NULL, &bad_out) == FALSE);
    CHECK(GetLastError() == ERROR_NOACCESS);

    uint8_t unaligned_info[GEN_INFO_SIZE + 4];
    memcpy(unaligned_info + 1, info1, GEN_INFO_SIZE);
    CHECK(pNtUserInitializeGenericHidInjection(unaligned_info + 1, &bad_out) == FALSE);
    CHECK(GetLastError() == ERROR_NOACCESS);

    // Nonzero unverified/unsupported info fields -> ERROR_NOT_SUPPORTED.
    static const size_t kBadOffs[] = { 0x00u, 0x08u, 0x18u, 0x2Au, 0x30u, 0x38u, 0x3Fu };
    for (size_t i = 0; i < sizeof(kBadOffs) / sizeof(kBadOffs[0]); ++i) {
        _Alignas(4) uint8_t bad_info[GEN_INFO_SIZE];
        fill_info(bad_info, kVendorDescNoRid, (uint16_t)sizeof(kVendorDescNoRid));
        bad_info[kBadOffs[i]] = 1u;
        CHECK(pNtUserInitializeGenericHidInjection(bad_info, &bad_out) == FALSE);
        CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    }

    // Zero descriptor ptr/len and misaligned descriptor ptr.
    _Alignas(4) uint8_t zero_info[GEN_INFO_SIZE];
    memset(zero_info, 0, sizeof(zero_info));
    CHECK(pNtUserInitializeGenericHidInjection(zero_info, &bad_out) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    _Alignas(4) uint8_t zero_len_info[GEN_INFO_SIZE];
    fill_info(zero_len_info, kVendorDescNoRid, 0u);
    CHECK(pNtUserInitializeGenericHidInjection(zero_len_info, &bad_out) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    _Alignas(4) uint8_t null_desc_info[GEN_INFO_SIZE];
    fill_info(null_desc_info, NULL, (uint16_t)sizeof(kVendorDescNoRid));
    CHECK(pNtUserInitializeGenericHidInjection(null_desc_info, &bad_out) == FALSE);
    CHECK(GetLastError() == ERROR_NOACCESS);

    uint8_t unaligned_desc[32];
    memcpy(unaligned_desc + 1, kVendorDescNoRid, sizeof(kVendorDescNoRid));
    _Alignas(4) uint8_t bad_align_desc[GEN_INFO_SIZE];
    fill_info(bad_align_desc, unaligned_desc + 1, (uint16_t)sizeof(kVendorDescNoRid));
    CHECK(pNtUserInitializeGenericHidInjection(bad_align_desc, &bad_out) == FALSE);
    CHECK(GetLastError() == ERROR_NOACCESS);

    // Non-vendor descriptors (Digitizer / Mouse) and multi-TLC -> ERROR_NOT_SUPPORTED.
    _Alignas(4) uint8_t dig_info[GEN_INFO_SIZE];
    fill_info(dig_info, kDigitizerDesc, (uint16_t)sizeof(kDigitizerDesc));
    CHECK(pNtUserInitializeGenericHidInjection(dig_info, &bad_out) == FALSE);
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);

    _Alignas(4) uint8_t mouse_info[GEN_INFO_SIZE];
    fill_info(mouse_info, kMouseDesc, (uint16_t)sizeof(kMouseDesc));
    CHECK(pNtUserInitializeGenericHidInjection(mouse_info, &bad_out) == FALSE);
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);

    _Alignas(4) uint8_t multi_tlc[44];
    memcpy(multi_tlc, kVendorDescNoRid, sizeof(kVendorDescNoRid));
    memcpy(multi_tlc + sizeof(kVendorDescNoRid), kVendorDescNoRid, sizeof(kVendorDescNoRid));
    _Alignas(4) uint8_t multi_info[GEN_INFO_SIZE];
    fill_info(multi_info, multi_tlc, (uint16_t)(sizeof(kVendorDescNoRid) * 2u));
    CHECK(pNtUserInitializeGenericHidInjection(multi_info, &bad_out) == FALSE);
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);

    // Output-only, truncated, unclosed collection, non-Application TLC -> ERROR_INVALID_PARAMETER.
    _Alignas(4) uint8_t out_only_info[GEN_INFO_SIZE];
    fill_info(out_only_info, kVendorOutputOnlyDesc, (uint16_t)sizeof(kVendorOutputOnlyDesc));
    CHECK(pNtUserInitializeGenericHidInjection(out_only_info, &bad_out) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    _Alignas(4) uint8_t trunc_desc[4] = { 0x06u, 0x00u, 0x00u, 0x00u };
    _Alignas(4) uint8_t trunc_info[GEN_INFO_SIZE];
    fill_info(trunc_info, trunc_desc, 2u);
    CHECK(pNtUserInitializeGenericHidInjection(trunc_info, &bad_out) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    _Alignas(4) uint8_t unclosed_info[GEN_INFO_SIZE];
    fill_info(unclosed_info, kVendorDescNoRid, (uint16_t)(sizeof(kVendorDescNoRid) - 1u));
    CHECK(pNtUserInitializeGenericHidInjection(unclosed_info, &bad_out) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    _Alignas(4) uint8_t phys_desc[sizeof(kVendorDescNoRid)];
    memcpy(phys_desc, kVendorDescNoRid, sizeof(kVendorDescNoRid));
    phys_desc[6] = 0x00u; // Physical collection
    _Alignas(4) uint8_t phys_info[GEN_INFO_SIZE];
    fill_info(phys_info, phys_desc, (uint16_t)sizeof(phys_desc));
    CHECK(pNtUserInitializeGenericHidInjection(phys_info, &bad_out) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // PAGE_READONLY, PAGE_NOACCESS, and PAGE_GUARD straddle checks.
    CHECK(pNtUserInitializeGenericHidInjection(info1, NULL) == FALSE);
    CHECK(GetLastError() == ERROR_NOACCESS);

    uint8_t *pair = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE * 2u, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
    CHECK(pair != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(pair, PAGE_STRIDE, PAGE_READONLY, &old_prot));
    CHECK(VirtualProtect(pair + PAGE_STRIDE, PAGE_STRIDE, PAGE_READWRITE | PAGE_GUARD, &old_prot));

    CHECK(pNtUserInitializeGenericHidInjection(info1, (HANDLE *)(void *)pair) == FALSE);
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(pNtUserInitializeGenericHidInjection(pair + PAGE_STRIDE - 0x20u, &bad_out) == FALSE);
    CHECK(GetLastError() == ERROR_NOACCESS);

    _Alignas(4) uint8_t guard_desc_info[GEN_INFO_SIZE];
    fill_info(guard_desc_info, pair + PAGE_STRIDE - 8u, (uint16_t)sizeof(kVendorDescNoRid));
    CHECK(pNtUserInitializeGenericHidInjection(guard_desc_info, &bad_out) == FALSE);
    CHECK(GetLastError() == ERROR_NOACCESS);

    // InjectGenericHidInput negative validation.
    CHECK(pNtUserInjectGenericHidInput(dev1, rep1, 0u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pNtUserInjectGenericHidInput(NULL, rep1, (UINT32)sizeof(rep1)) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(pNtUserInjectGenericHidInput((HANDLE)(uintptr_t)0x5CFFFFFCu, rep1, (UINT32)sizeof(rep1)) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(pNtUserInjectGenericHidInput(dev1, rep1, 4u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pNtUserInjectGenericHidInput(dev1, rep1, 6u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pNtUserInjectGenericHidInput(dev1, NULL, 5u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    uint8_t unaligned_rep[8];
    memset(unaligned_rep, 0, sizeof(unaligned_rep));
    CHECK(pNtUserInjectGenericHidInput(dev1, unaligned_rep + 1, 5u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pNtUserInjectGenericHidInput(dev1, pair + PAGE_STRIDE - 4u, 5u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    CHECK(VirtualProtect(pair, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));
    CHECK(pNtUserInjectGenericHidInput(dev1, pair, 5u) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(VirtualFree(pair, 0, MEM_RELEASE));

    // 6. Teardown via NtUserRemoveInjectionDevice and DestroySyntheticPointerDevice.
    CHECK(pNtUserRemoveInjectionDevice(dev1) == TRUE);
    CHECK(pNtUserRemoveInjectionDevice(dev1) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(pNtUserInjectGenericHidInput(dev1, rep1, (UINT32)sizeof(rep1)) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(pPeekMessageW(&m, hwnd1, GEN_WM_INPUT, GEN_WM_INPUT, PM_REMOVE) == FALSE);

    SetLastError(0);
    pDestroySyntheticPointerDevice(dev2);
    CHECK(GetLastError() == 0u);
    CHECK(pInjectGenericHidInput(dev2, rep2, (UINT32)sizeof(rep2)) == FALSE);
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    // Re-created device gets a strictly distinct handle.
    HANDLE dev3 = NULL;
    CHECK(pNtUserInitializeGenericHidInjection(info1, &dev3) == TRUE);
    CHECK(dev3 != NULL && dev3 != dev1 && dev3 != dev2);
    CHECK(pNtUserRemoveInjectionDevice(dev3) == TRUE);

    // Clean up raw input registrations and guest windows.
    rid[0].dwFlags = GEN_RIDEV_REMOVE;
    rid[0].hwndTarget = NULL;
    rid[1].dwFlags = GEN_RIDEV_REMOVE;
    rid[1].hwndTarget = NULL;
    CHECK(pRegisterRawInputDevices(rid, 2u, (UINT)sizeof(GenRawInputDevice)) == TRUE);
    CHECK(pDestroyWindow(hwnd2) == TRUE);
    CHECK(pDestroyWindow(hwnd1) == TRUE);
    CHECK(pUnregisterClassW(cls_name, hinst) == TRUE);

    puts("PASS zero_generic309");
    return 0;
}
