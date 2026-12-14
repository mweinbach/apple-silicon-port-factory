// Verified Win64 dynamic guest test for win32u input-space, OneCore transform
// mode, and uniform-space DPI mapping syscalls backed by win32u/space102.rs:
//   NtConfigureInputSpace (+ user32 #2638),
//   NtInputSpaceRegionFromPoint,
//   NtSetCursorInputSpace (+ user32 #2639),
//   NtSetPointerDeviceInputSpace,
//   NtUserGetPointerDeviceInputSpace,
//   NtEnableOneCoreTransformMode,
//   NtIsOneCoreTransformMode,
//   NtUserGetUniformSpaceMapping (+ user32 #2652).
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define BIND(mod, name, type) \
    type p##name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(p##name != NULL)

#define PAGE_STRIDE 0x4000u

#define LEGACY_SPACE_LUID  0xFFFFFFFE00000000ULL
#define DEFAULT_MOUSE_LUID 0x0000000000000000ULL

#define REGION_FLAG_PRIMARY     0x1u
#define REGION_FLAG_DISPLAY     0x2u
#define REGION_FLAG_NON_DISPLAY 0x4u

#define PT_TOUCH_VAL 2u
#define PT_PEN_VAL   3u
#define FEEDBACK_NONE 3u

#ifndef ERROR_INVALID_HANDLE
#define ERROR_INVALID_HANDLE 6u
#endif
#ifndef ERROR_INVALID_PARAMETER
#define ERROR_INVALID_PARAMETER 87u
#endif
#ifndef ERROR_NOACCESS
#define ERROR_NOACCESS 998u
#endif
#ifndef ERROR_INVALID_MONITOR_HANDLE
#define ERROR_INVALID_MONITOR_HANDLE 1461u
#endif
#ifndef MONITOR_DEFAULTTOPRIMARY
#define MONITOR_DEFAULTTOPRIMARY 1u
#endif
#ifndef RIM_TYPEMOUSE
#define RIM_TYPEMOUSE 0u
#endif
#ifndef KEY_READ
#define KEY_READ 0x00020019u
#endif
#ifndef KEY_WRITE
#define KEY_WRITE 0x00020006u
#endif
#ifndef REG_DWORD
#define REG_DWORD 4u
#endif

typedef struct {
    uint32_t low_part;
    int32_t  high_part;
    uint32_t flags;
} TEST_INPUT_SPACE;

typedef struct {
    RECT     output_rect;          // +0x00
    uint32_t flags;                // +0x10
    uint16_t dpi;                  // +0x14
    uint16_t raw_dpi;              // +0x16
    uint8_t  display_meta[0x8c];   // +0x18..+0xa4
    uint32_t orientation;          // +0xa4
    RECT     mode_rect;            // +0xa8
    RECT     content_rect;         // +0xb8
} TEST_INPUT_SPACE_REGION;

typedef struct {
    HANDLE hDevice;
    DWORD  dwType;
} TEST_RAWINPUTDEVICELIST;

typedef struct {
    DWORD cbSize;
    RECT  rcMonitor;
    RECT  rcWork;
    DWORD dwFlags;
} TEST_MONITORINFO;

_Static_assert(sizeof(TEST_INPUT_SPACE) == 0x0c, "INPUT_SPACE size");
_Static_assert(sizeof(TEST_INPUT_SPACE_REGION) == 0xc8, "INPUT_SPACE_REGION size");
_Static_assert(offsetof(TEST_INPUT_SPACE_REGION, flags) == 0x10, "region flags off");
_Static_assert(offsetof(TEST_INPUT_SPACE_REGION, dpi) == 0x14, "region dpi off");
_Static_assert(offsetof(TEST_INPUT_SPACE_REGION, raw_dpi) == 0x16, "region raw_dpi off");
_Static_assert(offsetof(TEST_INPUT_SPACE_REGION, orientation) == 0xa4, "region orient off");
_Static_assert(offsetof(TEST_INPUT_SPACE_REGION, mode_rect) == 0xa8, "region mode_rect off");
_Static_assert(offsetof(TEST_INPUT_SPACE_REGION, content_rect) == 0xb8, "region content_rect off");
_Static_assert(sizeof(TEST_RAWINPUTDEVICELIST) == 16, "RAWINPUTDEVICELIST size");
_Static_assert(sizeof(RECT) == 16, "RECT size");

typedef BOOL (WINAPI *PFN_NtConfigureInputSpace)(const void *, const void *, uint32_t);
typedef BOOL (WINAPI *PFN_NtInputSpaceRegionFromPoint)(uint64_t, uint64_t, void *);
typedef BOOL (WINAPI *PFN_NtSetCursorInputSpace)(uint64_t);
typedef BOOL (WINAPI *PFN_NtSetPointerDeviceInputSpace)(HANDLE, const uint64_t *, const RECT *);
typedef BOOL (WINAPI *PFN_NtUserGetPointerDeviceInputSpace)(HANDLE, uint64_t *);
typedef BOOL (WINAPI *PFN_NtEnableOneCoreTransformMode)(void);
typedef BOOL (WINAPI *PFN_NtIsOneCoreTransformMode)(void);
typedef BOOL (WINAPI *PFN_NtUserGetUniformSpaceMapping)(HANDLE, RECT *);

typedef HANDLE (WINAPI *PFN_CreateSyntheticPointerDevice)(uint32_t, uint32_t, uint32_t);
typedef void   (WINAPI *PFN_DestroySyntheticPointerDevice)(HANDLE);
typedef UINT   (WINAPI *PFN_GetRawInputDeviceList)(TEST_RAWINPUTDEVICELIST *, PUINT, UINT);
typedef HMONITOR (WINAPI *PFN_MonitorFromPoint)(POINT, DWORD);
typedef BOOL   (WINAPI *PFN_GetMonitorInfoW)(HMONITOR, TEST_MONITORINFO *);
typedef BOOL   (CALLBACK *PFN_MONITORENUMPROC)(HMONITOR, HDC, LPRECT, LPARAM);
typedef BOOL   (WINAPI *PFN_EnumDisplayMonitors)(HDC, LPCRECT, PFN_MONITORENUMPROC, LPARAM);

typedef LONG (WINAPI *PFN_RegCreateKeyExW)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LONG (WINAPI *PFN_RegQueryValueExW)(
    HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LONG (WINAPI *PFN_RegSetValueExW)(
    HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *PFN_RegDeleteValueW)(HKEY, LPCWSTR);
typedef LONG (WINAPI *PFN_RegCloseKey)(HKEY);

static uint64_t pack_pt(LONG x, LONG y) {
    return (uint64_t)(uint32_t)x | ((uint64_t)(uint32_t)y << 32);
}

static void init_space_hdr(TEST_INPUT_SPACE *hdr, uint64_t id, uint32_t flags) {
    hdr->low_part = (uint32_t)(id & 0xffffffffu);
    hdr->high_part = (int32_t)(uint32_t)(id >> 32);
    hdr->flags = flags;
}

static void init_display_region(
    TEST_INPUT_SPACE_REGION *r,
    LONG l, LONG t, LONG ri, LONG b,
    uint32_t flags, uint16_t dpi, uint16_t raw_dpi,
    uint32_t orient,
    LONG mw, LONG mh,
    LONG cl, LONG ct, LONG cr, LONG cb
) {
    memset(r, 0, sizeof(*r));
    r->output_rect.left = l;
    r->output_rect.top = t;
    r->output_rect.right = ri;
    r->output_rect.bottom = b;
    r->flags = flags;
    r->dpi = dpi;
    r->raw_dpi = raw_dpi;
    r->orientation = orient;
    r->mode_rect.left = 0;
    r->mode_rect.top = 0;
    r->mode_rect.right = mw;
    r->mode_rect.bottom = mh;
    r->content_rect.left = cl;
    r->content_rect.top = ct;
    r->content_rect.right = cr;
    r->content_rect.bottom = cb;
}

static void init_virtual_region(
    TEST_INPUT_SPACE_REGION *r,
    LONG l, LONG t, LONG ri, LONG b,
    uint32_t flags, uint16_t dpi, uint16_t raw_dpi
) {
    memset(r, 0, sizeof(*r));
    r->output_rect.left = l;
    r->output_rect.top = t;
    r->output_rect.right = ri;
    r->output_rect.bottom = b;
    r->flags = flags;
    r->dpi = dpi;
    r->raw_dpi = raw_dpi;
}

typedef struct {
    RECT rects[16];
    int  count;
} MON_LIST;

static BOOL CALLBACK collect_mon_cb(HMONITOR hmon, HDC hdc, LPRECT lprc, LPARAM lp) {
    (void)hmon;
    (void)hdc;
    MON_LIST *ml = (MON_LIST *)(uintptr_t)lp;
    if (lprc != NULL && ml->count < 16) {
        ml->rects[ml->count++] = *lprc;
    }
    return TRUE;
}

static int monitors_are_horizontal_stripe(const MON_LIST *ml) {
    if (ml->count <= 0) {
        return 0;
    }
    if (ml->count == 1) {
        return 1;
    }
    RECT sorted[16];
    for (int i = 0; i < ml->count; ++i) {
        sorted[i] = ml->rects[i];
    }
    for (int i = 0; i < ml->count; ++i) {
        for (int j = i + 1; j < ml->count; ++j) {
            if (sorted[j].left < sorted[i].left) {
                RECT tmp = sorted[i];
                sorted[i] = sorted[j];
                sorted[j] = tmp;
            }
        }
    }
    for (int i = 0; i + 1 < ml->count; ++i) {
        if (sorted[i].right != sorted[i + 1].left) {
            return 0;
        }
    }
    return 1;
}

int main(void) {
    HMODULE win32u = LoadLibraryW(L"win32u.dll");
    HMODULE user32 = LoadLibraryW(L"user32.dll");
    HMODULE advapi32 = LoadLibraryW(L"advapi32.dll");
    CHECK(win32u != NULL && user32 != NULL && advapi32 != NULL);

    BIND(win32u, NtConfigureInputSpace, PFN_NtConfigureInputSpace);
    BIND(win32u, NtInputSpaceRegionFromPoint, PFN_NtInputSpaceRegionFromPoint);
    BIND(win32u, NtSetCursorInputSpace, PFN_NtSetCursorInputSpace);
    BIND(win32u, NtSetPointerDeviceInputSpace, PFN_NtSetPointerDeviceInputSpace);
    BIND(win32u, NtUserGetPointerDeviceInputSpace, PFN_NtUserGetPointerDeviceInputSpace);
    BIND(win32u, NtEnableOneCoreTransformMode, PFN_NtEnableOneCoreTransformMode);
    BIND(win32u, NtIsOneCoreTransformMode, PFN_NtIsOneCoreTransformMode);
    BIND(win32u, NtUserGetUniformSpaceMapping, PFN_NtUserGetUniformSpaceMapping);

    // Retail user32.dll ordinal forwarders (#2638, #2639, #2652).
    PFN_NtConfigureInputSpace user_cfg_space =
        (PFN_NtConfigureInputSpace)(void *)GetProcAddress(user32, MAKEINTRESOURCEA(2638));
    PFN_NtSetCursorInputSpace user_set_cursor =
        (PFN_NtSetCursorInputSpace)(void *)GetProcAddress(user32, MAKEINTRESOURCEA(2639));
    PFN_NtUserGetUniformSpaceMapping user_uniform =
        (PFN_NtUserGetUniformSpaceMapping)(void *)GetProcAddress(user32, MAKEINTRESOURCEA(2652));
    CHECK(user_cfg_space != NULL && user_set_cursor != NULL && user_uniform != NULL);

    BIND(user32, CreateSyntheticPointerDevice, PFN_CreateSyntheticPointerDevice);
    BIND(user32, DestroySyntheticPointerDevice, PFN_DestroySyntheticPointerDevice);
    BIND(user32, GetRawInputDeviceList, PFN_GetRawInputDeviceList);
    BIND(user32, MonitorFromPoint, PFN_MonitorFromPoint);
    BIND(user32, GetMonitorInfoW, PFN_GetMonitorInfoW);
    BIND(user32, EnumDisplayMonitors, PFN_EnumDisplayMonitors);

    BIND(advapi32, RegCreateKeyExW, PFN_RegCreateKeyExW);
    BIND(advapi32, RegQueryValueExW, PFN_RegQueryValueExW);
    BIND(advapi32, RegSetValueExW, PFN_RegSetValueExW);
    BIND(advapi32, RegDeleteValueW, PFN_RegDeleteValueW);
    BIND(advapi32, RegCloseKey, PFN_RegCloseKey);

    // Prepare 0x4000-stride guard-page region [RW page | NOACCESS page] and RO page.
    uint8_t *guard_pair = (uint8_t *)VirtualAlloc(
        NULL, 2u * PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(guard_pair != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(guard_pair + PAGE_STRIDE, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    uint8_t *ro_page = (uint8_t *)VirtualAlloc(
        NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));

    // Locate live guest mouse raw-input handle via GetRawInputDeviceList.
    UINT raw_cnt = 0;
    CHECK(pGetRawInputDeviceList(NULL, &raw_cnt, (UINT)sizeof(TEST_RAWINPUTDEVICELIST)) == 0);
    CHECK(raw_cnt > 0 && raw_cnt <= 64);
    TEST_RAWINPUTDEVICELIST raw_list[64];
    UINT got_raw = pGetRawInputDeviceList(
        raw_list, &raw_cnt, (UINT)sizeof(TEST_RAWINPUTDEVICELIST));
    CHECK(got_raw != (UINT)-1 && got_raw > 0);
    HANDLE mouse_raw = NULL;
    HANDLE kbd_raw = NULL;
    for (UINT i = 0; i < got_raw; ++i) {
        if (raw_list[i].dwType == RIM_TYPEMOUSE && mouse_raw == NULL) {
            mouse_raw = raw_list[i].hDevice;
        } else if (raw_list[i].dwType == 1u && kbd_raw == NULL) {
            kbd_raw = raw_list[i].hDevice;
        }
    }
    CHECK(mouse_raw != NULL);

    // Query primary monitor info for legacy input space & uniform space tests.
    POINT pt_zero = { 0, 0 };
    HMONITOR hmon_primary = pMonitorFromPoint(pt_zero, MONITOR_DEFAULTTOPRIMARY);
    CHECK(hmon_primary != NULL);
    TEST_MONITORINFO mi;
    memset(&mi, 0, sizeof(mi));
    mi.cbSize = sizeof(mi);
    CHECK(pGetMonitorInfoW(hmon_primary, &mi));

    // 1. Initial state: mouse & legacy input space active.
    uint64_t luid = 0;
    SetLastError(0x10200001u);
    CHECK(pNtUserGetPointerDeviceInputSpace(INVALID_HANDLE_VALUE, &luid));
    CHECK(luid == LEGACY_SPACE_LUID);
    CHECK(GetLastError() == 0x10200001u);

    luid = 0;
    CHECK(pNtUserGetPointerDeviceInputSpace(mouse_raw, &luid));
    CHECK(luid == LEGACY_SPACE_LUID);

    TEST_INPUT_SPACE_REGION reg_out;
    memset(&reg_out, 0, sizeof(reg_out));
    SetLastError(0x10200002u);
    CHECK(pNtInputSpaceRegionFromPoint(
        LEGACY_SPACE_LUID, pack_pt(mi.rcMonitor.left, mi.rcMonitor.top), &reg_out));
    CHECK(GetLastError() == 0x10200002u);
    CHECK(reg_out.output_rect.left == mi.rcMonitor.left);
    CHECK(reg_out.output_rect.top == mi.rcMonitor.top);
    CHECK((reg_out.flags & REGION_FLAG_PRIMARY) != 0);

    // 2. Configure spaces A & B (via win32u and user32 #2638).
    const uint64_t space_a = 0x000001020000000aULL;
    const uint64_t space_b = 0x000001020000000bULL;
    const uint64_t space_c = 0x000001020000000cULL;

    TEST_INPUT_SPACE hdr_a, hdr_b, hdr_c;
    init_space_hdr(&hdr_a, space_a, 0u);
    init_space_hdr(&hdr_b, space_b, 0u);
    init_space_hdr(&hdr_c, space_c, 0u);

    TEST_INPUT_SPACE_REGION regs_a[2];
    init_display_region(
        &regs_a[0], 100, 50, 500, 350, REGION_FLAG_DISPLAY, 0u, 144u,
        1u, 400, 300, 0, 0, 400, 300);
    regs_a[0].display_meta[0x18] = 0xAAu;
    regs_a[0].display_meta[0x19] = 0x55u;
    init_virtual_region(
        &regs_a[1], -100, -50, 100, 50, REGION_FLAG_NON_DISPLAY, 120u, 0u);

    TEST_INPUT_SPACE_REGION reg_b;
    init_display_region(
        &reg_b, 600, 0, 1400, 600, REGION_FLAG_DISPLAY, 192u, 192u,
        2u, 800, 600, 10, 20, 790, 580);

    SetLastError(0x10200003u);
    CHECK(pNtConfigureInputSpace(&hdr_a, regs_a, 2u));
    CHECK(GetLastError() == 0x10200003u);
    CHECK(user_cfg_space(&hdr_b, &reg_b, 1u));
    CHECK(GetLastError() == 0x10200003u);

    // Space A became default; legacy space is gone.
    CHECK(pNtUserGetPointerDeviceInputSpace(INVALID_HANDLE_VALUE, &luid));
    CHECK(luid == space_a);
    CHECK(!pNtInputSpaceRegionFromPoint(LEGACY_SPACE_LUID, pack_pt(0, 0), &reg_out));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // RegionFromPoint positive hits, normalized DPIs, primary bit, and half-open misses.
    SetLastError(0x10200004u);
    CHECK(pNtInputSpaceRegionFromPoint(space_a, pack_pt(100, 50), &reg_out));
    CHECK(GetLastError() == 0x10200004u);
    CHECK(reg_out.dpi == 144u && reg_out.raw_dpi == 144u);
    CHECK((reg_out.flags & REGION_FLAG_PRIMARY) == 0);
    CHECK(reg_out.display_meta[0x18] == 0xAAu && reg_out.display_meta[0x19] == 0x55u);

    CHECK(!pNtInputSpaceRegionFromPoint(space_a, pack_pt(500, 50), NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    CHECK(pNtInputSpaceRegionFromPoint(space_a, pack_pt(0, 0), &reg_out));
    CHECK(reg_out.dpi == 120u && reg_out.raw_dpi == 120u);
    CHECK((reg_out.flags & REGION_FLAG_PRIMARY) != 0);

    CHECK(pNtInputSpaceRegionFromPoint(space_b, pack_pt(1399, 599), &reg_out));
    CHECK(reg_out.orientation == 2u);
    CHECK(reg_out.content_rect.left == 10 && reg_out.content_rect.right == 790);

    // 3. Cursor input space routing via win32u and user32 #2639.
    SetLastError(0x10200005u);
    CHECK(pNtSetCursorInputSpace(space_b));
    CHECK(GetLastError() == 0x10200005u);
    CHECK(pNtUserGetPointerDeviceInputSpace(INVALID_HANDLE_VALUE, &luid));
    CHECK(luid == space_b);
    CHECK(pNtUserGetPointerDeviceInputSpace(mouse_raw, &luid));
    CHECK(luid == space_b);

    // Pending future space C falls back to default A until C is configured.
    CHECK(user_set_cursor(space_c));
    CHECK(pNtUserGetPointerDeviceInputSpace(INVALID_HANDLE_VALUE, &luid));
    CHECK(luid == space_a);

    TEST_INPUT_SPACE_REGION reg_c;
    init_virtual_region(&reg_c, 0, 0, 300, 200, REGION_FLAG_NON_DISPLAY, 0u, 0u);
    CHECK(pNtConfigureInputSpace(&hdr_c, &reg_c, 1u));
    CHECK(pNtUserGetPointerDeviceInputSpace(INVALID_HANDLE_VALUE, &luid));
    CHECK(luid == space_c);

    // Default cursor LUID (0) reverts to default space A.
    CHECK(pNtSetCursorInputSpace(DEFAULT_MOUSE_LUID));
    CHECK(pNtUserGetPointerDeviceInputSpace(INVALID_HANDLE_VALUE, &luid));
    CHECK(luid == space_a);

    // 4. Synthetic pointer devices (touch & pen) input-space binding + reconciliation.
    HANDLE touch = pCreateSyntheticPointerDevice(PT_TOUCH_VAL, 4u, FEEDBACK_NONE);
    HANDLE pen = pCreateSyntheticPointerDevice(PT_PEN_VAL, 1u, FEEDBACK_NONE);
    CHECK(touch != NULL && pen != NULL);

    CHECK(pNtUserGetPointerDeviceInputSpace(touch, &luid));
    CHECK(luid == space_a);

    RECT dev_bounds = { 600, 0, 1000, 400 };
    SetLastError(0x10200006u);
    CHECK(pNtSetPointerDeviceInputSpace(touch, &space_b, &dev_bounds));
    CHECK(GetLastError() == 0x10200006u);
    CHECK(pNtUserGetPointerDeviceInputSpace(touch, &luid));
    CHECK(luid == space_b);
    CHECK(pNtUserGetPointerDeviceInputSpace(pen, &luid));
    CHECK(luid == space_a);

    // Unknown space ID fails with ERROR_INVALID_PARAMETER without disturbing touch binding.
    uint64_t bogus_space = 0x0000010299999999ULL;
    CHECK(!pNtSetPointerDeviceInputSpace(touch, &bogus_space, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(pNtUserGetPointerDeviceInputSpace(touch, &luid));
    CHECK(luid == space_b);

    // Unaligned space_id & bounds inputs allowed for NtSetPointerDeviceInputSpace.
    uint8_t u_id[sizeof(uint64_t) + 2];
    uint8_t u_rc[sizeof(RECT) + 2];
    memset(u_id, 0xCC, sizeof(u_id));
    memset(u_rc, 0xDD, sizeof(u_rc));
    memcpy(u_id + 1, &space_c, sizeof(space_c));
    memcpy(u_rc + 1, &dev_bounds, sizeof(dev_bounds));
    CHECK(pNtSetPointerDeviceInputSpace(
        pen, (const uint64_t *)(u_id + 1), (const RECT *)(u_rc + 1)));
    CHECK(pNtUserGetPointerDeviceInputSpace(pen, &luid));
    CHECK(luid == space_c);
    CHECK(u_id[0] == 0xCC && u_id[sizeof(uint64_t) + 1] == 0xCC);
    CHECK(u_rc[0] == 0xDD && u_rc[sizeof(RECT) + 1] == 0xDD);

    // Deleting space B reconciles touch back to default space A.
    CHECK(pNtConfigureInputSpace(&hdr_b, NULL, 0u));
    CHECK(pNtUserGetPointerDeviceInputSpace(touch, &luid));
    CHECK(luid == space_a);

    // Clearing pen binding via NULL space_id reverts pen to default space A.
    CHECK(pNtSetPointerDeviceInputSpace(pen, NULL, NULL));
    CHECK(pNtUserGetPointerDeviceInputSpace(pen, &luid));
    CHECK(luid == space_a);

    // 5. Unaligned I/O & 0x4000-stride guard-page + PAGE_READONLY regressions.
    // Unaligned input_space header allowed; misaligned regions rejected (ERROR_NOACCESS).
    uint8_t u_hdr[sizeof(TEST_INPUT_SPACE) + 2];
    memset(u_hdr, 0x77, sizeof(u_hdr));
    TEST_INPUT_SPACE hdr_d;
    init_space_hdr(&hdr_d, 0x000001020000000dULL, 0u);
    memcpy(u_hdr + 1, &hdr_d, sizeof(hdr_d));
    CHECK(pNtConfigureInputSpace(u_hdr + 1, &reg_c, 1u));
    CHECK(u_hdr[0] == 0x77 && u_hdr[sizeof(TEST_INPUT_SPACE) + 1] == 0x77);

    uint8_t u_reg_in[sizeof(TEST_INPUT_SPACE_REGION) + 8];
    memset(u_reg_in, 0, sizeof(u_reg_in));
    memcpy(u_reg_in + 1, &reg_c, sizeof(reg_c));
    CHECK(!pNtConfigureInputSpace(&hdr_d, u_reg_in + 1, 1u));
    CHECK(GetLastError() == ERROR_NOACCESS);

    // Unaligned output buffers allowed on RegionFromPoint and GetPointerDeviceInputSpace.
    uint8_t u_reg_out[sizeof(TEST_INPUT_SPACE_REGION) + 2];
    memset(u_reg_out, 0x33, sizeof(u_reg_out));
    CHECK(pNtInputSpaceRegionFromPoint(0x000001020000000dULL, pack_pt(10, 10), u_reg_out + 1));
    CHECK(u_reg_out[0] == 0x33 && u_reg_out[sizeof(TEST_INPUT_SPACE_REGION) + 1] == 0x33);

    uint8_t u_luid_out[sizeof(uint64_t) + 2];
    memset(u_luid_out, 0x44, sizeof(u_luid_out));
    CHECK(pNtUserGetPointerDeviceInputSpace(INVALID_HANDLE_VALUE, (uint64_t *)(u_luid_out + 1)));
    uint64_t copied_luid = 0;
    memcpy(&copied_luid, u_luid_out + 1, sizeof(copied_luid));
    CHECK(copied_luid == space_a);
    CHECK(u_luid_out[0] == 0x44 && u_luid_out[sizeof(uint64_t) + 1] == 0x44);

    // Guard-page straddles at PAGE_STRIDE (0x4000) boundary -> ERROR_NOACCESS.
    CHECK(!pNtConfigureInputSpace(guard_pair + PAGE_STRIDE - 4, NULL, 0u));
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(!pNtConfigureInputSpace(&hdr_d, guard_pair + PAGE_STRIDE - 0x40, 1u));
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(!pNtInputSpaceRegionFromPoint(
        space_a, pack_pt(0, 0), guard_pair + PAGE_STRIDE - 0x40));
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(!pNtInputSpaceRegionFromPoint(space_a, pack_pt(0, 0), ro_page));
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(!pNtSetPointerDeviceInputSpace(
        touch, (const uint64_t *)(guard_pair + PAGE_STRIDE - 4), NULL));
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(!pNtSetPointerDeviceInputSpace(
        touch, NULL, (const RECT *)(guard_pair + PAGE_STRIDE - 8)));
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(!pNtUserGetPointerDeviceInputSpace(
        INVALID_HANDLE_VALUE, (uint64_t *)(guard_pair + PAGE_STRIDE - 4)));
    CHECK(GetLastError() == ERROR_NOACCESS);
    CHECK(!pNtUserGetPointerDeviceInputSpace(INVALID_HANDLE_VALUE, (uint64_t *)ro_page));
    CHECK(GetLastError() == ERROR_NOACCESS);

    // Validation & handle negative checks.
    TEST_INPUT_SPACE bad_legacy, bad_flags;
    init_space_hdr(&bad_legacy, LEGACY_SPACE_LUID, 0u);
    init_space_hdr(&bad_flags, 0x1020001u, 1u);
    CHECK(!pNtConfigureInputSpace(&bad_legacy, NULL, 0u));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pNtConfigureInputSpace(&bad_flags, NULL, 0u));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pNtConfigureInputSpace(&hdr_d, NULL, 0x02000000u));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    TEST_INPUT_SPACE_REGION bad_reg;
    init_virtual_region(&bad_reg, 0, 0, 100, 100, REGION_FLAG_DISPLAY | REGION_FLAG_NON_DISPLAY, 96u, 96u);
    CHECK(!pNtConfigureInputSpace(&hdr_d, &bad_reg, 1u));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    init_virtual_region(&bad_reg, 0, 0, 100, 100, REGION_FLAG_NON_DISPLAY, 95u, 96u);
    CHECK(!pNtConfigureInputSpace(&hdr_d, &bad_reg, 1u));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    init_display_region(&bad_reg, 0, 0, 200, 100, REGION_FLAG_DISPLAY, 96u, 96u, 5u, 200, 100, 0, 0, 200, 100);
    CHECK(!pNtConfigureInputSpace(&hdr_d, &bad_reg, 1u));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    init_display_region(&bad_reg, 0, 0, 200, 100, REGION_FLAG_DISPLAY, 96u, 96u, 1u, 200, 100, 0, 0, 201, 100);
    CHECK(!pNtConfigureInputSpace(&hdr_d, &bad_reg, 1u));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    CHECK(!pNtUserGetPointerDeviceInputSpace(NULL, &luid));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    if (kbd_raw != NULL) {
        CHECK(!pNtUserGetPointerDeviceInputSpace(kbd_raw, &luid));
        CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    }
    CHECK(!pNtSetPointerDeviceInputSpace(INVALID_HANDLE_VALUE, NULL, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pNtSetPointerDeviceInputSpace(mouse_raw, NULL, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // Delete all custom spaces -> legacy space restored.
    CHECK(pNtConfigureInputSpace(&hdr_a, NULL, 0u));
    CHECK(pNtConfigureInputSpace(&hdr_c, NULL, 0u));
    CHECK(pNtConfigureInputSpace(&hdr_d, NULL, 0u));
    CHECK(pNtUserGetPointerDeviceInputSpace(INVALID_HANDLE_VALUE, &luid));
    CHECK(luid == LEGACY_SPACE_LUID);
    CHECK(pNtUserGetPointerDeviceInputSpace(touch, &luid));
    CHECK(luid == LEGACY_SPACE_LUID);

    pDestroySyntheticPointerDevice(touch);
    pDestroySyntheticPointerDevice(pen);
    CHECK(!pNtUserGetPointerDeviceInputSpace(touch, &luid));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(!pNtSetPointerDeviceInputSpace(touch, NULL, NULL));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);

    // 6. OneCore transform mode: FALSE -> Enable -> TRUE, preserving LastError.
    SetLastError(0x10200010u);
    CHECK(!pNtIsOneCoreTransformMode());
    CHECK(GetLastError() == 0x10200010u);
    CHECK(pNtEnableOneCoreTransformMode());
    CHECK(pNtIsOneCoreTransformMode());
    CHECK(GetLastError() == 0x10200010u);

    // 7. NtUserGetUniformSpaceMapping (+ user32 #2652): HMONITOR validation,
    //    registry toggle, unaligned output, and guard-page checks.
    RECT u_rect;
    memset(&u_rect, 0, sizeof(u_rect));
    CHECK(!pNtUserGetUniformSpaceMapping(NULL, &u_rect));
    CHECK(GetLastError() == ERROR_INVALID_MONITOR_HANDLE);
    CHECK(!user_uniform((HANDLE)(uintptr_t)0xdeadbeefu, &u_rect));
    CHECK(GetLastError() == ERROR_INVALID_MONITOR_HANDLE);

    HKEY hdwm = NULL;
    CHECK(pRegCreateKeyExW(
        HKEY_LOCAL_MACHINE, L"Software\\Microsoft\\Windows\\DWM",
        0u, NULL, 0u, KEY_READ | KEY_WRITE, NULL, &hdwm, NULL) == 0);
    DWORD prev_type = 0, prev_len = sizeof(DWORD), prev_val = 0;
    int had_prev = (pRegQueryValueExW(
        hdwm, L"UniformSpaceDpiMode", NULL, &prev_type, (LPBYTE)&prev_val, &prev_len) == 0);

    // Disabled (0): returns FALSE without probing out_rect, preserving LastError.
    DWORD val_off = 0u;
    CHECK(pRegSetValueExW(
        hdwm, L"UniformSpaceDpiMode", 0u, REG_DWORD, (const BYTE *)&val_off, sizeof(val_off)) == 0);
    SetLastError(0x10200011u);
    CHECK(!pNtUserGetUniformSpaceMapping((HANDLE)hmon_primary, NULL));
    CHECK(GetLastError() == 0x10200011u);

    // Enabled (1): positive path on horizontal-stripe monitors via win32u and user32 #2652.
    MON_LIST mon_list;
    memset(&mon_list, 0, sizeof(mon_list));
    CHECK(pEnumDisplayMonitors(NULL, NULL, collect_mon_cb, (LPARAM)(uintptr_t)&mon_list));

    DWORD val_on = 1u;
    CHECK(pRegSetValueExW(
        hdwm, L"UniformSpaceDpiMode", 0u, REG_DWORD, (const BYTE *)&val_on, sizeof(val_on)) == 0);
    if (monitors_are_horizontal_stripe(&mon_list)) {
        uint8_t u_mrect[sizeof(RECT) + 2];
        memset(u_mrect, 0x5Au, sizeof(u_mrect));
        SetLastError(0x10200012u);
        CHECK(pNtUserGetUniformSpaceMapping((HANDLE)hmon_primary, (RECT *)(u_mrect + 1)));
        CHECK(GetLastError() == 0x10200012u);
        CHECK(u_mrect[0] == 0x5Au && u_mrect[sizeof(RECT) + 1] == 0x5Au);
        RECT got_a;
        memcpy(&got_a, u_mrect + 1, sizeof(got_a));
        CHECK(got_a.right > got_a.left && got_a.bottom > got_a.top);

        RECT got_b;
        memset(&got_b, 0, sizeof(got_b));
        CHECK(user_uniform((HANDLE)hmon_primary, &got_b));
        CHECK(got_a.left == got_b.left && got_a.top == got_b.top
            && got_a.right == got_b.right && got_a.bottom == got_b.bottom);

        // Null, RO, and guard-straddling out_rect -> ERROR_NOACCESS.
        CHECK(!pNtUserGetUniformSpaceMapping((HANDLE)hmon_primary, NULL));
        CHECK(GetLastError() == ERROR_NOACCESS);
        CHECK(!pNtUserGetUniformSpaceMapping((HANDLE)hmon_primary, (RECT *)ro_page));
        CHECK(GetLastError() == ERROR_NOACCESS);
        CHECK(!pNtUserGetUniformSpaceMapping(
            (HANDLE)hmon_primary, (RECT *)(guard_pair + PAGE_STRIDE - 8)));
        CHECK(GetLastError() == ERROR_NOACCESS);
    }

    // Restore original UniformSpaceDpiMode value.
    if (had_prev) {
        CHECK(pRegSetValueExW(
            hdwm, L"UniformSpaceDpiMode", 0u, prev_type, (const BYTE *)&prev_val, prev_len) == 0);
    } else {
        (void)pRegDeleteValueW(hdwm, L"UniformSpaceDpiMode");
    }
    CHECK(pRegCloseKey(hdwm) == 0);

    CHECK(VirtualFree(ro_page, 0u, MEM_RELEASE));
    CHECK(VirtualFree(guard_pair, 0u, MEM_RELEASE));

    puts("PASS zero_space102");
    return 0;
}
