// Verified Win64 dynamic guest test for win32u!NtRIMGetDevicePropertiesLockfree
// backed by win32u/rim71.rs.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>

#define BIND(mod, name, type) \
    type name = (type)(void *)GetProcAddress(mod, #name); \
    CHECK(name)

typedef LONG NTSTATUS;
#define NT_STATUS_SUCCESS           ((NTSTATUS)0x00000000L)
#define NT_STATUS_INVALID_HANDLE    ((NTSTATUS)0xC0000008L)
#define NT_STATUS_INVALID_PARAMETER ((NTSTATUS)0xC000000DL)

#define R71_RIM_TYPEMOUSE    0u
#define R71_RIM_TYPEKEYBOARD 1u
#define R71_RIM_TYPEHID      2u
#define R71_RIDI_DEVICENAME  0x20000007u
#define R71_RIDI_DEVICEINFO  0x2000000Bu

#define R71_PROP_SIZE           0x28u
#define R71_PROP_KEYBOARD       1u
#define R71_PROP_MOUSE          2u
#define R71_PROP_HID            3u
#define R71_PROP_DEVICE_NAME    4u
#define R71_PROP_MONITOR_HANDLE 5u
#define R71_PROP_IS_INJECTED    6u

typedef struct {
    HANDLE hDevice;
    DWORD  dwType;
} R71RawInputDeviceList;

typedef struct {
    USHORT Length;
    USHORT MaximumLength;
    ULONG  Reserved;
    PWSTR  Buffer;
} R71UnicodeString;

_Static_assert(sizeof(R71RawInputDeviceList) == 16, "Win64 RAWINPUTDEVICELIST size");
_Static_assert(sizeof(R71UnicodeString) == 16, "Win64 UNICODE_STRING size");

typedef NTSTATUS (WINAPI *GetDevicePropertiesLockfreeFn)(HANDLE, PVOID);
typedef NTSTATUS (WINAPI *QueryDevicePathFn)(const R71UnicodeString *, HANDLE *);
typedef UINT     (WINAPI *GetRawDevListFn)(R71RawInputDeviceList *, PUINT, UINT);
typedef UINT     (WINAPI *GetRawDevInfoWFn)(HANDLE, UINT, LPVOID, PUINT);

static uint16_t rd_u16(const unsigned char *p, size_t off) {
    uint16_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static uint32_t rd_u32(const unsigned char *p, size_t off) {
    uint32_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static uint64_t rd_u64(const unsigned char *p, size_t off) {
    uint64_t v = 0;
    memcpy(&v, p + off, sizeof(v));
    return v;
}

static void wr_u32(unsigned char *p, size_t off, uint32_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static void wr_u64(unsigned char *p, size_t off, uint64_t v) {
    memcpy(p + off, &v, sizeof(v));
}

static int verify_name_property(
    GetDevicePropertiesLockfreeFn get_props,
    QueryDevicePathFn query_path,
    GetRawDevInfoWFn info_w,
    HANDLE h_dev
) {
    UINT ref_chars = 0;
    CHECK(info_w(h_dev, R71_RIDI_DEVICENAME, NULL, &ref_chars) == 0);
    CHECK(ref_chars > 2 && ref_chars <= 512);

    WCHAR ref_name[512];
    UINT got_ref = info_w(h_dev, R71_RIDI_DEVICENAME, ref_name, &ref_chars);
    CHECK(got_ref == ref_chars);
    CHECK(ref_name[ref_chars - 1] == 0);

    // 1. Selector 4 size query (out_buf == NULL).
    unsigned char props[R71_PROP_SIZE];
    memset(props, 0x99, sizeof(props));
    wr_u32(props, 0, R71_PROP_DEVICE_NAME);
    wr_u32(props, 8, 0);
    wr_u64(props, 16, 0);
    CHECK(get_props(h_dev, props) == NT_STATUS_SUCCESS);
    CHECK(rd_u32(props, 8) == ref_chars);
    for (size_t i = 4; i < 8; ++i) CHECK(props[i] == 0x99);
    for (size_t i = 12; i < 16; ++i) CHECK(props[i] == 0x99);
    for (size_t i = 24; i < R71_PROP_SIZE; ++i) CHECK(props[i] == 0x99);

    // 2. Short buffer fails cleanly without modifying count or destination.
    unsigned char short_buf[1024];
    memset(short_buf, 0xEE, sizeof(short_buf));
    wr_u32(props, 8, ref_chars - 1u);
    wr_u64(props, 16, (uint64_t)(uintptr_t)short_buf);
    CHECK(get_props(h_dev, props) == NT_STATUS_INVALID_PARAMETER);
    CHECK(rd_u32(props, 8) == ref_chars - 1u);
    for (size_t i = 0; i < (size_t)ref_chars * 2u; ++i) {
        CHECK(short_buf[i] == 0xEE);
    }

    // 3. Exact copy into unaligned destination buffer matches RIDI_DEVICENAME
    //    and round-trips through NtRIMQueryDevicePath.
    unsigned char raw_dst[1028];
    memset(raw_dst, 0xBB, sizeof(raw_dst));
    wr_u32(props, 8, ref_chars + 4u);
    wr_u64(props, 16, (uint64_t)(uintptr_t)(raw_dst + 1));
    CHECK(get_props(h_dev, props) == NT_STATUS_SUCCESS);
    CHECK(rd_u32(props, 8) == ref_chars + 4u);
    CHECK(raw_dst[0] == 0xBB);
    CHECK(raw_dst[1 + (size_t)ref_chars * 2u] == 0xBB);

    WCHAR got_name[512];
    memcpy(got_name, raw_dst + 1, (size_t)ref_chars * sizeof(WCHAR));
    CHECK(memcmp(got_name, ref_name, (size_t)ref_chars * sizeof(WCHAR)) == 0);
    CHECK(got_name[0] == L'\\' && got_name[1] == L'\\' && got_name[2] == L'?' && got_name[3] == L'\\');

    R71UnicodeString us = {
        (USHORT)((ref_chars - 1u) * 2u),
        (USHORT)(ref_chars * 2u),
        0,
        got_name,
    };
    HANDLE resolved = NULL;
    CHECK(query_path(&us, &resolved) == NT_STATUS_SUCCESS);
    CHECK(resolved == h_dev);
    return 0;
}

int main(void) {
    HMODULE w32u = LoadLibraryA("win32u.dll");
    HMODULE u32  = LoadLibraryA("user32.dll");
    CHECK(w32u && u32 && is_port_builtin(w32u) && is_port_builtin(u32));

    BIND(w32u, NtRIMGetDevicePropertiesLockfree, GetDevicePropertiesLockfreeFn);
    BIND(w32u, NtRIMQueryDevicePath, QueryDevicePathFn);
    BIND(u32, GetRawInputDeviceList, GetRawDevListFn);
    BIND(u32, GetRawInputDeviceInfoW, GetRawDevInfoWFn);

    UINT count = 0;
    CHECK(GetRawInputDeviceList(NULL, &count, (UINT)sizeof(R71RawInputDeviceList)) == 0);
    CHECK(count >= 2);

    R71RawInputDeviceList *list = (R71RawInputDeviceList *)calloc(count, sizeof(R71RawInputDeviceList));
    CHECK(list != NULL);
    UINT listed = GetRawInputDeviceList(list, &count, (UINT)sizeof(R71RawInputDeviceList));
    CHECK(listed == count);

    HANDLE h_mouse = NULL;
    HANDLE h_kbd = NULL;
    HANDLE h_hid = NULL;
    for (UINT i = 0; i < listed; ++i) {
        if (list[i].dwType == R71_RIM_TYPEMOUSE && !h_mouse) {
            h_mouse = list[i].hDevice;
        } else if (list[i].dwType == R71_RIM_TYPEKEYBOARD && !h_kbd) {
            h_kbd = list[i].hDevice;
        } else if (list[i].dwType == R71_RIM_TYPEHID && !h_hid) {
            h_hid = list[i].hDevice;
        }
    }
    CHECK(h_mouse != NULL && h_kbd != NULL && h_mouse != h_kbd);

    SetLastError(0x13572468u);

    // -----------------------------------------------------------------------
    // 1. Mouse attributes parity with GetRawInputDeviceInfoW(RIDI_DEVICEINFO)
    // -----------------------------------------------------------------------
    unsigned char rid_mouse[32];
    UINT rid_sz = 32;
    memset(rid_mouse, 0, sizeof(rid_mouse));
    CHECK(GetRawInputDeviceInfoW(h_mouse, R71_RIDI_DEVICEINFO, rid_mouse, &rid_sz) == 32u);
    CHECK(rd_u32(rid_mouse, 4) == R71_RIM_TYPEMOUSE);

    const uint32_t mouse_selectors[2] = { 0u, 99u };
    for (size_t s = 0; s < 2; ++s) {
        unsigned char props[R71_PROP_SIZE];
        memset(props, 0xA5, sizeof(props));
        wr_u32(props, 0, mouse_selectors[s]);
        CHECK(NtRIMGetDevicePropertiesLockfree(h_mouse, props) == NT_STATUS_SUCCESS);
        CHECK(rd_u32(props, 0) == R71_PROP_MOUSE);
        for (size_t i = 4; i < 8; ++i) CHECK(props[i] == 0xA5);
        uint16_t mouse_id = rd_u16(props, 8);
        CHECK((uint32_t)(mouse_id & 0x7FFFu) == rd_u32(rid_mouse, 8));
        CHECK((uint32_t)(mouse_id >> 15) == (rd_u32(rid_mouse, 20) ? 1u : 0u));
        CHECK((uint32_t)rd_u16(props, 10) == rd_u32(rid_mouse, 12));
        CHECK((uint32_t)rd_u16(props, 12) == rd_u32(rid_mouse, 16));
        CHECK(rd_u16(props, 14) == 0u);
        CHECK(rd_u32(props, 16) == 0u);
        for (size_t i = 20; i < R71_PROP_SIZE; ++i) CHECK(props[i] == 0xA5);
    }

    // -----------------------------------------------------------------------
    // 2. Keyboard attributes parity with GetRawInputDeviceInfoW(RIDI_DEVICEINFO)
    // -----------------------------------------------------------------------
    unsigned char rid_kbd[32];
    rid_sz = 32;
    memset(rid_kbd, 0, sizeof(rid_kbd));
    CHECK(GetRawInputDeviceInfoW(h_kbd, R71_RIDI_DEVICEINFO, rid_kbd, &rid_sz) == 32u);
    CHECK(rd_u32(rid_kbd, 4) == R71_RIM_TYPEKEYBOARD);

    unsigned char kbd_props[R71_PROP_SIZE];
    memset(kbd_props, 0x5A, sizeof(kbd_props));
    wr_u32(kbd_props, 0, 0u);
    CHECK(NtRIMGetDevicePropertiesLockfree(h_kbd, kbd_props) == NT_STATUS_SUCCESS);
    CHECK(rd_u32(kbd_props, 0) == R71_PROP_KEYBOARD);
    for (size_t i = 4; i < 8; ++i) CHECK(kbd_props[i] == 0x5A);
    CHECK((uint32_t)kbd_props[8] == rd_u32(rid_kbd, 8));
    CHECK((uint32_t)kbd_props[9] == rd_u32(rid_kbd, 12));
    CHECK((uint32_t)rd_u16(kbd_props, 10) == rd_u32(rid_kbd, 16));
    CHECK((uint32_t)rd_u16(kbd_props, 12) == rd_u32(rid_kbd, 20));
    CHECK((uint32_t)rd_u16(kbd_props, 14) == rd_u32(rid_kbd, 24));
    CHECK((uint32_t)rd_u16(kbd_props, 16) == rd_u32(rid_kbd, 28));
    for (size_t i = 18; i < 36; ++i) CHECK(kbd_props[i] == 0);
    for (size_t i = 36; i < R71_PROP_SIZE; ++i) CHECK(kbd_props[i] == 0x5A);

    // -----------------------------------------------------------------------
    // 3. Unaligned pDeviceProperties buffer
    // -----------------------------------------------------------------------
    unsigned char raw_unaligned[R71_PROP_SIZE + 2];
    memset(raw_unaligned, 0xCC, sizeof(raw_unaligned));
    wr_u32(raw_unaligned, 1, 0u);
    CHECK(NtRIMGetDevicePropertiesLockfree(h_mouse, raw_unaligned + 1) == NT_STATUS_SUCCESS);
    CHECK(raw_unaligned[0] == 0xCC && raw_unaligned[R71_PROP_SIZE + 1] == 0xCC);
    CHECK(rd_u32(raw_unaligned, 1) == R71_PROP_MOUSE);

    // -----------------------------------------------------------------------
    // 4. Selectors 4 (path), 5 (monitor), and 6 (is_injected)
    // -----------------------------------------------------------------------
    CHECK(verify_name_property(NtRIMGetDevicePropertiesLockfree, NtRIMQueryDevicePath, GetRawInputDeviceInfoW, h_mouse) == 0);
    CHECK(verify_name_property(NtRIMGetDevicePropertiesLockfree, NtRIMQueryDevicePath, GetRawInputDeviceInfoW, h_kbd) == 0);

    const HANDLE base_devs[2] = { h_mouse, h_kbd };
    for (size_t d = 0; d < 2; ++d) {
        unsigned char sel5[R71_PROP_SIZE];
        memset(sel5, 0x66, sizeof(sel5));
        wr_u32(sel5, 0, R71_PROP_MONITOR_HANDLE);
        unsigned char sel5_before[R71_PROP_SIZE];
        memcpy(sel5_before, sel5, sizeof(sel5));
        CHECK(NtRIMGetDevicePropertiesLockfree(base_devs[d], sel5) == NT_STATUS_INVALID_PARAMETER);
        CHECK(memcmp(sel5, sel5_before, sizeof(sel5)) == 0);

        unsigned char sel6[R71_PROP_SIZE];
        memset(sel6, 0x77, sizeof(sel6));
        wr_u32(sel6, 0, R71_PROP_IS_INJECTED);
        CHECK(NtRIMGetDevicePropertiesLockfree(base_devs[d], sel6) == NT_STATUS_SUCCESS);
        CHECK(rd_u32(sel6, 0) == R71_PROP_IS_INJECTED);
        for (size_t i = 4; i < 8; ++i) CHECK(sel6[i] == 0x77);
        CHECK(sel6[8] == 0);
        for (size_t i = 9; i < R71_PROP_SIZE; ++i) CHECK(sel6[i] == 0x77);
    }

    // -----------------------------------------------------------------------
    // 5. Negative: invalid handles, null/unmapped pointers, PAGE_READONLY page
    // -----------------------------------------------------------------------
    unsigned char untouched[R71_PROP_SIZE];
    memset(untouched, 0x44, sizeof(untouched));
    unsigned char untouched_ref[R71_PROP_SIZE];
    memcpy(untouched_ref, untouched, sizeof(untouched));

    const HANDLE bad_handles[4] = {
        NULL,
        INVALID_HANDLE_VALUE,
        (HANDLE)(intptr_t)-2,
        (HANDLE)(uintptr_t)0xDEADu,
    };
    for (size_t i = 0; i < 4; ++i) {
        CHECK(NtRIMGetDevicePropertiesLockfree(bad_handles[i], NULL) == NT_STATUS_INVALID_HANDLE);
        CHECK(NtRIMGetDevicePropertiesLockfree(bad_handles[i], untouched) == NT_STATUS_INVALID_HANDLE);
        CHECK(memcmp(untouched, untouched_ref, sizeof(untouched)) == 0);
    }

    CHECK(NtRIMGetDevicePropertiesLockfree(h_mouse, NULL) == NT_STATUS_INVALID_PARAMETER);
    CHECK(NtRIMGetDevicePropertiesLockfree(h_mouse, (PVOID)(uintptr_t)0x1000u) == NT_STATUS_INVALID_PARAMETER);
    CHECK(GetLastError() == 0x13572468u);

    unsigned char *ro_page = (unsigned char *)VirtualAlloc(NULL, 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    memset(ro_page, 0, 0x140);

    UINT mouse_chars = 0;
    CHECK(GetRawInputDeviceInfoW(h_mouse, R71_RIDI_DEVICENAME, NULL, &mouse_chars) == 0);
    CHECK(mouse_chars > 2 && mouse_chars <= 512);
    WCHAR ref_mouse_name[512];
    CHECK(GetRawInputDeviceInfoW(h_mouse, R71_RIDI_DEVICENAME, ref_mouse_name, &mouse_chars) == mouse_chars);

    WCHAR ro_copy_dst[512];
    memset(ro_copy_dst, 0, sizeof(ro_copy_dst));

    unsigned char *p0 = ro_page;
    unsigned char *p4_size = ro_page + 0x40;
    unsigned char *p4_copy = ro_page + 0x80;
    unsigned char *p4_bad = ro_page + 0xC0;
    unsigned char *p6 = ro_page + 0x100;

    wr_u32(p4_size, 0, R71_PROP_DEVICE_NAME);
    wr_u32(p4_copy, 0, R71_PROP_DEVICE_NAME);
    wr_u32(p4_copy, 8, mouse_chars);
    wr_u64(p4_copy, 16, (uint64_t)(uintptr_t)ro_copy_dst);
    wr_u32(p4_bad, 0, R71_PROP_DEVICE_NAME);
    wr_u32(p4_bad, 8, mouse_chars);
    wr_u64(p4_bad, 16, (uint64_t)(uintptr_t)(ro_page + 0x400));
    wr_u32(p6, 0, R71_PROP_IS_INJECTED);

    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, 4096, PAGE_READONLY, &old_prot));
    SetLastError(0x24681357u);
    CHECK(NtRIMGetDevicePropertiesLockfree(h_mouse, p0) == NT_STATUS_INVALID_PARAMETER);
    CHECK(NtRIMGetDevicePropertiesLockfree(h_mouse, p4_size) == NT_STATUS_INVALID_PARAMETER);
    CHECK(NtRIMGetDevicePropertiesLockfree(h_mouse, p4_copy) == NT_STATUS_SUCCESS);
    CHECK(memcmp(ro_copy_dst, ref_mouse_name, (size_t)mouse_chars * sizeof(WCHAR)) == 0);
    CHECK(NtRIMGetDevicePropertiesLockfree(h_mouse, p4_bad) == NT_STATUS_INVALID_PARAMETER);
    CHECK(NtRIMGetDevicePropertiesLockfree(h_mouse, p6) == NT_STATUS_INVALID_PARAMETER);
    CHECK(GetLastError() == 0x24681357u);
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));

    // -----------------------------------------------------------------------
    // 6. Optional live HID device parity when present on the host
    // -----------------------------------------------------------------------
    if (h_hid != NULL) {
        unsigned char rid_hid[32];
        rid_sz = 32;
        memset(rid_hid, 0, sizeof(rid_hid));
        CHECK(GetRawInputDeviceInfoW(h_hid, R71_RIDI_DEVICEINFO, rid_hid, &rid_sz) == 32u);
        CHECK(rd_u32(rid_hid, 4) == R71_RIM_TYPEHID);

        unsigned char hid_props[R71_PROP_SIZE];
        memset(hid_props, 0x3C, sizeof(hid_props));
        wr_u32(hid_props, 0, 0u);
        CHECK(NtRIMGetDevicePropertiesLockfree(h_hid, hid_props) == NT_STATUS_SUCCESS);
        CHECK(rd_u32(hid_props, 0) == R71_PROP_HID);
        for (size_t i = 4; i < 8; ++i) CHECK(hid_props[i] == 0x3C);
        CHECK((uint32_t)rd_u16(hid_props, 8) == rd_u32(rid_hid, 8));
        CHECK((uint32_t)rd_u16(hid_props, 10) == rd_u32(rid_hid, 12));
        CHECK((uint32_t)rd_u16(hid_props, 12) == rd_u32(rid_hid, 16));
        for (size_t i = 14; i < 16; ++i) CHECK(hid_props[i] == 0x3C);
        CHECK(rd_u64(hid_props, 16) == 0u);
        CHECK(rd_u32(hid_props, 24) == 0u);
        for (size_t i = 28; i < R71_PROP_SIZE; ++i) CHECK(hid_props[i] == 0x3C);

        CHECK(verify_name_property(NtRIMGetDevicePropertiesLockfree, NtRIMQueryDevicePath, GetRawInputDeviceInfoW, h_hid) == 0);

        unsigned char hid_sel6[R71_PROP_SIZE];
        memset(hid_sel6, 0x77, sizeof(hid_sel6));
        wr_u32(hid_sel6, 0, R71_PROP_IS_INJECTED);
        CHECK(NtRIMGetDevicePropertiesLockfree(h_hid, hid_sel6) == NT_STATUS_SUCCESS);
        CHECK(hid_sel6[8] == 0);
    }

    free(list);
    puts("PASS zero_rim71");
    return 0;
}
