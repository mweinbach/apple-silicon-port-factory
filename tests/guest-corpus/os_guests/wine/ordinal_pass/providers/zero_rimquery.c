// Verified Win64 win32u.dll metadata-backed Raw Input Manager query syscalls
// (rimquery, 3 syscalls):
// - NtRIMAreSiblingDevices
// - NtRIMQueryDevicePath
// - NtRIMGetDevicePreparsedDataLockfree
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdlib.h>

#define BIND(mod, name, type) \
    type name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(name)

typedef LONG NTSTATUS;
#define NT_STATUS_SUCCESS               ((NTSTATUS)0x00000000L)
#define NT_STATUS_ACCESS_VIOLATION      ((NTSTATUS)0xC0000005L)
#define NT_STATUS_INVALID_HANDLE        ((NTSTATUS)0xC0000008L)
#define NT_STATUS_INVALID_PARAMETER     ((NTSTATUS)0xC000000DL)
#define NT_STATUS_OBJECT_NAME_NOT_FOUND ((NTSTATUS)0xC0000034L)

#define RQ_RIM_TYPEMOUSE    0u
#define RQ_RIM_TYPEKEYBOARD 1u
#define RQ_RIM_TYPEHID      2u
#define RQ_RIDI_PREPARSEDDATA 0x20000005u
#define RQ_RIDI_DEVICENAME    0x20000007u
#define RQ_HIDP_STATUS_SUCCESS ((NTSTATUS)0x00110000L)

typedef struct {
    USHORT Length;
    USHORT MaximumLength;
    ULONG  Reserved;
    PWSTR  Buffer;
} RqUnicodeString;

typedef struct {
    HANDLE hDevice;
    DWORD  dwType;
} RqRawInputDeviceList;

_Static_assert(sizeof(RqUnicodeString) == 16, "Win64 UNICODE_STRING size");
_Static_assert(offsetof(RqUnicodeString, Buffer) == 8, "Win64 UNICODE_STRING Buffer offset");
_Static_assert(sizeof(RqRawInputDeviceList) == 16, "Win64 RAWINPUTDEVICELIST size");

typedef NTSTATUS (WINAPI *AreSiblingDevicesFn)(HANDLE, HANDLE, ULONG *);
typedef NTSTATUS (WINAPI *QueryDevicePathFn)(const RqUnicodeString *, HANDLE *);
typedef NTSTATUS (WINAPI *GetPreparsedLockfreeFn)(HANDLE, PVOID, ULONG *);

typedef UINT     (WINAPI *GetRawDevListFn)(RqRawInputDeviceList *, PUINT, UINT);
typedef UINT     (WINAPI *GetRawDevInfoWFn)(HANDLE, UINT, LPVOID, PUINT);
typedef NTSTATUS (WINAPI *HidPGetCapsFn)(const VOID *, VOID *);

static WCHAR ascii_lower(WCHAR c) {
    return (c >= L'A' && c <= L'Z') ? (WCHAR)(c + (L'a' - L'A')) : c;
}

static int fetch_device_name(GetRawDevInfoWFn info_w, HANDLE dev, WCHAR *out, UINT cap, UINT *out_chars) {
    UINT need = 0;
    CHECK(info_w(dev, RQ_RIDI_DEVICENAME, NULL, &need) == 0);
    CHECK(need > 1 && need <= cap);
    UINT got = info_w(dev, RQ_RIDI_DEVICENAME, out, &need);
    CHECK(got == need);
    CHECK(out[need - 1] == 0);
    *out_chars = need - 1;
    return 0;
}

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    CHECK(w32u && u32 && is_port_builtin(w32u) && is_port_builtin(u32));

    BIND(w32u, NtRIMAreSiblingDevices, AreSiblingDevicesFn);
    BIND(w32u, NtRIMQueryDevicePath, QueryDevicePathFn);
    BIND(w32u, NtRIMGetDevicePreparsedDataLockfree, GetPreparsedLockfreeFn);

    BIND(u32, GetRawInputDeviceList, GetRawDevListFn);
    BIND(u32, GetRawInputDeviceInfoW, GetRawDevInfoWFn);

    // Enumerate live raw input devices via standard USER32 API.
    UINT count = 0;
    CHECK(GetRawInputDeviceList(NULL, &count, (UINT)sizeof(RqRawInputDeviceList)) == 0);
    CHECK(count >= 2);

    RqRawInputDeviceList *list = (RqRawInputDeviceList *)calloc(count, sizeof(RqRawInputDeviceList));
    CHECK(list != NULL);
    UINT listed = GetRawInputDeviceList(list, &count, (UINT)sizeof(RqRawInputDeviceList));
    CHECK(listed == count);

    HANDLE h_mouse = NULL;
    HANDLE h_kbd = NULL;
    HANDLE h_hid = NULL;
    for (UINT i = 0; i < listed; ++i) {
        if (list[i].dwType == RQ_RIM_TYPEMOUSE && !h_mouse) {
            h_mouse = list[i].hDevice;
        } else if (list[i].dwType == RQ_RIM_TYPEKEYBOARD && !h_kbd) {
            h_kbd = list[i].hDevice;
        } else if (list[i].dwType == RQ_RIM_TYPEHID && !h_hid) {
            h_hid = list[i].hDevice;
        }
    }
    CHECK(h_mouse != NULL && h_kbd != NULL && h_mouse != h_kbd);

    // -----------------------------------------------------------------------
    // 1. NtRIMQueryDevicePath
    // -----------------------------------------------------------------------
    WCHAR mouse_name[256];
    UINT mouse_len = 0;
    CHECK(fetch_device_name(GetRawInputDeviceInfoW, h_mouse, mouse_name, 256, &mouse_len) == 0);

    WCHAR kbd_name[256];
    UINT kbd_len = 0;
    CHECK(fetch_device_name(GetRawInputDeviceInfoW, h_kbd, kbd_name, 256, &kbd_len) == 0);

    RqUnicodeString us_mouse = {
        (USHORT)(mouse_len * 2),
        (USHORT)((mouse_len + 1) * 2),
        0,
        mouse_name,
    };
    HANDLE resolved = (HANDLE)(uintptr_t)0xBEEFu;
    CHECK(NtRIMQueryDevicePath(&us_mouse, &resolved) == NT_STATUS_SUCCESS);
    CHECK(resolved == h_mouse);

    // Lowercase ASCII + NT \??\ prefix + optional trailing NUL inside Length.
    WCHAR nt_mouse[256];
    CHECK(mouse_len >= 4 && mouse_name[0] == L'\\' && mouse_name[1] == L'\\'
        && mouse_name[2] == L'?' && mouse_name[3] == L'\\');
    nt_mouse[0] = L'\\';
    nt_mouse[1] = L'?';
    nt_mouse[2] = L'?';
    nt_mouse[3] = L'\\';
    for (UINT i = 4; i < mouse_len; ++i) {
        nt_mouse[i] = ascii_lower(mouse_name[i]);
    }
    nt_mouse[mouse_len] = 0;
    RqUnicodeString us_nt_mouse = {
        (USHORT)((mouse_len + 1) * 2),
        (USHORT)((mouse_len + 1) * 2),
        0,
        nt_mouse,
    };
    resolved = NULL;
    CHECK(NtRIMQueryDevicePath(&us_nt_mouse, &resolved) == NT_STATUS_SUCCESS);
    CHECK(resolved == h_mouse);

    // Keyboard round-trip.
    RqUnicodeString us_kbd = {
        (USHORT)(kbd_len * 2),
        (USHORT)((kbd_len + 1) * 2),
        0,
        kbd_name,
    };
    resolved = NULL;
    CHECK(NtRIMQueryDevicePath(&us_kbd, &resolved) == NT_STATUS_SUCCESS);
    CHECK(resolved == h_kbd);

    // Unaligned UNICODE_STRING and unaligned output HANDLE.
    unsigned char raw_us[sizeof(RqUnicodeString) + 2];
    unsigned char raw_h[sizeof(HANDLE) + 2];
    memset(raw_us, 0x55, sizeof(raw_us));
    memset(raw_h, 0xAA, sizeof(raw_h));
    memcpy(raw_us + 1, &us_mouse, sizeof(us_mouse));
    CHECK(NtRIMQueryDevicePath((const RqUnicodeString *)(raw_us + 1), (HANDLE *)(raw_h + 1)) == NT_STATUS_SUCCESS);
    HANDLE unaligned_h = NULL;
    memcpy(&unaligned_h, raw_h + 1, sizeof(unaligned_h));
    CHECK(unaligned_h == h_mouse);
    CHECK(raw_h[0] == 0xAA && raw_h[sizeof(HANDLE) + 1] == 0xAA);

    // Negative: null/unmapped pointers, malformed UNICODE_STRING, unknown path.
    HANDLE sentinel = (HANDLE)(uintptr_t)0x12345678u;
    resolved = sentinel;
    CHECK(NtRIMQueryDevicePath(NULL, &resolved) == NT_STATUS_INVALID_PARAMETER);
    CHECK(resolved == sentinel);
    CHECK(NtRIMQueryDevicePath(&us_mouse, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(NtRIMQueryDevicePath((const RqUnicodeString *)(uintptr_t)0x1000u, &resolved) == NT_STATUS_ACCESS_VIOLATION);
    CHECK(resolved == sentinel);
    CHECK(NtRIMQueryDevicePath(&us_mouse, (HANDLE *)(uintptr_t)0x1000u) == NT_STATUS_ACCESS_VIOLATION);

    RqUnicodeString bad_empty = { 0, 0, 0, mouse_name };
    CHECK(NtRIMQueryDevicePath(&bad_empty, &resolved) == NT_STATUS_INVALID_PARAMETER);
    CHECK(resolved == sentinel);

    RqUnicodeString bad_odd = { 3, 4, 0, mouse_name };
    CHECK(NtRIMQueryDevicePath(&bad_odd, &resolved) == NT_STATUS_INVALID_PARAMETER);
    CHECK(resolved == sentinel);

    RqUnicodeString bad_over = { 8, 4, 0, mouse_name };
    CHECK(NtRIMQueryDevicePath(&bad_over, &resolved) == NT_STATUS_INVALID_PARAMETER);
    CHECK(resolved == sentinel);

    RqUnicodeString bad_nullbuf = { 4, 4, 0, NULL };
    CHECK(NtRIMQueryDevicePath(&bad_nullbuf, &resolved) == NT_STATUS_INVALID_PARAMETER);
    CHECK(resolved == sentinel);

    WCHAR embedded_nul[] = { L'\\', L'\\', L'?', L'\\', L'H', 0, L'X' };
    RqUnicodeString bad_emb = { (USHORT)sizeof(embedded_nul), (USHORT)sizeof(embedded_nul), 0, embedded_nul };
    CHECK(NtRIMQueryDevicePath(&bad_emb, &resolved) == NT_STATUS_INVALID_PARAMETER);
    CHECK(resolved == sentinel);

    WCHAR unknown_path[] = L"\\\\?\\HID#VID_9999&PID_9999#NoSuchDevice#{4d1e55b2-f16f-11cf-88cb-001111000030}";
    RqUnicodeString us_unknown = {
        (USHORT)((wcslen(unknown_path)) * 2),
        (USHORT)((wcslen(unknown_path) + 1) * 2),
        0,
        unknown_path,
    };
    CHECK(NtRIMQueryDevicePath(&us_unknown, &resolved) == NT_STATUS_OBJECT_NAME_NOT_FOUND);
    CHECK(resolved == sentinel);

    // -----------------------------------------------------------------------
    // 2. NtRIMAreSiblingDevices
    // -----------------------------------------------------------------------
    ULONG sib_pair[2] = { 0xDEADBEEFu, 0xCAFEBABEu };
    CHECK(NtRIMAreSiblingDevices(h_mouse, h_mouse, &sib_pair[0]) == NT_STATUS_SUCCESS);
    CHECK(sib_pair[0] == 1u && sib_pair[1] == 0xCAFEBABEu);

    CHECK(NtRIMAreSiblingDevices(h_kbd, h_kbd, &sib_pair[0]) == NT_STATUS_SUCCESS);
    CHECK(sib_pair[0] == 1u && sib_pair[1] == 0xCAFEBABEu);

    CHECK(NtRIMAreSiblingDevices(h_mouse, h_kbd, &sib_pair[0]) == NT_STATUS_SUCCESS);
    CHECK(sib_pair[0] == 0u && sib_pair[1] == 0xCAFEBABEu);

    CHECK(NtRIMAreSiblingDevices(h_kbd, h_mouse, &sib_pair[0]) == NT_STATUS_SUCCESS);
    CHECK(sib_pair[0] == 0u && sib_pair[1] == 0xCAFEBABEu);

    // Unaligned PULONG output.
    unsigned char raw_sib[6];
    memset(raw_sib, 0x77, sizeof(raw_sib));
    CHECK(NtRIMAreSiblingDevices(h_mouse, h_mouse, (ULONG *)(raw_sib + 1)) == NT_STATUS_SUCCESS);
    ULONG unaligned_sib = 0;
    memcpy(&unaligned_sib, raw_sib + 1, sizeof(unaligned_sib));
    CHECK(unaligned_sib == 1u);
    CHECK(raw_sib[0] == 0x77 && raw_sib[5] == 0x77);

    // Negative: null/unmapped output, invalid handles leave output unmodified.
    CHECK(NtRIMAreSiblingDevices(h_mouse, h_kbd, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(NtRIMAreSiblingDevices(h_mouse, h_kbd, (ULONG *)(uintptr_t)0x1000u) == NT_STATUS_ACCESS_VIOLATION);
    ULONG untouched_sib = 0x13572468u;
    CHECK(NtRIMAreSiblingDevices(NULL, h_mouse, &untouched_sib) == NT_STATUS_INVALID_HANDLE);
    CHECK(untouched_sib == 0x13572468u);
    CHECK(NtRIMAreSiblingDevices(h_mouse, NULL, &untouched_sib) == NT_STATUS_INVALID_HANDLE);
    CHECK(untouched_sib == 0x13572468u);
    CHECK(NtRIMAreSiblingDevices((HANDLE)(uintptr_t)0xDEADu, h_kbd, &untouched_sib) == NT_STATUS_INVALID_HANDLE);
    CHECK(untouched_sib == 0x13572468u);
    CHECK(NtRIMAreSiblingDevices(h_kbd, (HANDLE)(uintptr_t)0xDEADu, &untouched_sib) == NT_STATUS_INVALID_HANDLE);
    CHECK(untouched_sib == 0x13572468u);

    // -----------------------------------------------------------------------
    // 3. NtRIMGetDevicePreparsedDataLockfree
    // -----------------------------------------------------------------------
    CHECK(NtRIMGetDevicePreparsedDataLockfree(h_mouse, NULL, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(NtRIMGetDevicePreparsedDataLockfree(h_mouse, NULL, (ULONG *)(uintptr_t)0x1000u) == NT_STATUS_ACCESS_VIOLATION);

    ULONG pp_sentinel = 0x4242u;
    CHECK(NtRIMGetDevicePreparsedDataLockfree(h_mouse, NULL, &pp_sentinel) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pp_sentinel == 0x4242u);
    CHECK(NtRIMGetDevicePreparsedDataLockfree(h_kbd, NULL, &pp_sentinel) == NT_STATUS_INVALID_PARAMETER);
    CHECK(pp_sentinel == 0x4242u);
    CHECK(NtRIMGetDevicePreparsedDataLockfree(NULL, NULL, &pp_sentinel) == NT_STATUS_INVALID_HANDLE);
    CHECK(pp_sentinel == 0x4242u);
    CHECK(NtRIMGetDevicePreparsedDataLockfree((HANDLE)(uintptr_t)0xDEADu, NULL, &pp_sentinel) == NT_STATUS_INVALID_HANDLE);
    CHECK(pp_sentinel == 0x4242u);

    // If a live HID device is present on the host, verify full preparsed-data parity too.
    if (h_hid != NULL) {
        WCHAR hid_name[256];
        UINT hid_len = 0;
        CHECK(fetch_device_name(GetRawInputDeviceInfoW, h_hid, hid_name, 256, &hid_len) == 0);
        RqUnicodeString us_hid = {
            (USHORT)(hid_len * 2),
            (USHORT)((hid_len + 1) * 2),
            0,
            hid_name,
        };
        resolved = NULL;
        CHECK(NtRIMQueryDevicePath(&us_hid, &resolved) == NT_STATUS_SUCCESS);
        CHECK(resolved == h_hid);

        CHECK(NtRIMAreSiblingDevices(h_hid, h_hid, &sib_pair[0]) == NT_STATUS_SUCCESS);
        CHECK(sib_pair[0] == 1u);
        CHECK(NtRIMAreSiblingDevices(h_hid, h_mouse, &sib_pair[0]) == NT_STATUS_SUCCESS);
        CHECK(sib_pair[0] == 0u);

        ULONG need_pp = 0;
        CHECK(NtRIMGetDevicePreparsedDataLockfree(h_hid, NULL, &need_pp) == NT_STATUS_SUCCESS);
        CHECK(need_pp > 0 && need_pp <= 4096);

        UINT ref_need = 0;
        CHECK(GetRawInputDeviceInfoW(h_hid, RQ_RIDI_PREPARSEDDATA, NULL, &ref_need) == 0);
        CHECK(ref_need == need_pp);

        unsigned char *pp_buf = (unsigned char *)malloc(need_pp);
        unsigned char *ref_buf = (unsigned char *)malloc(ref_need);
        CHECK(pp_buf && ref_buf);
        ULONG cap = need_pp;
        CHECK(NtRIMGetDevicePreparsedDataLockfree(h_hid, pp_buf, &cap) == NT_STATUS_SUCCESS);
        CHECK(cap == need_pp);
        CHECK(GetRawInputDeviceInfoW(h_hid, RQ_RIDI_PREPARSEDDATA, ref_buf, &ref_need) == ref_need);
        CHECK(memcmp(pp_buf, ref_buf, need_pp) == 0);

        if (need_pp >= 8) {
            unsigned char short_buf[16];
            memset(short_buf, 0xEE, sizeof(short_buf));
            ULONG short_sz = 4;
            CHECK(NtRIMGetDevicePreparsedDataLockfree(h_hid, short_buf, &short_sz) == NT_STATUS_SUCCESS);
            CHECK(short_sz == 4);
            CHECK(memcmp(short_buf, ref_buf, 4) == 0);
            CHECK(short_buf[4] == 0xEE);
        }

        HMODULE hid = LoadLibraryA("hid.dll");
        CHECK(hid && is_port_builtin(hid));
        BIND(hid, HidP_GetCaps, HidPGetCapsFn);
        unsigned char caps[64];
        memset(caps, 0, sizeof(caps));
        CHECK(HidP_GetCaps(pp_buf, caps) == RQ_HIDP_STATUS_SUCCESS);

        free(pp_buf);
        free(ref_buf);
    }

    free(list);
    puts("PASS zero_rimquery");
    return 0;
}
