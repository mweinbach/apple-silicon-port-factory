// Dynamic Win64 guest test for verified guest-local cfgmgr32.dll retail export:
//   CMP_Register_Notification (retail ord #7, RVA 0x1f880)
// Cross-checks Win64 CM_NOTIFY_FILTER layout, writable/unwritable notify handle
// slots, unaligned filter/handle/client-name pointers, filter-before-client-name
// validation order, PAGE_NOACCESS client-name boundary safety, non-executable
// callback rejection, live registration/unregistration interop with
// CM_Register_Notification / CM_Unregister_Notification, and withheld stub
// thunk presence for the 12 unimplemented/retired cfgmgr32.dll exports.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name != NULL)

#define CR_SUCCESS        0x00u
#define CR_FAILURE        0x13u
#define CR_INVALID_DATA   0x1Fu

#define CM_NOTIFY_FILTER_SIZE                     0x1A0u
#define CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE     0u
#define CM_NOTIFY_FILTER_TYPE_DEVICEHANDLE        1u
#define CM_NOTIFY_FILTER_TYPE_DEVICEINSTANCE      2u
#define CM_NOTIFY_FILTER_FLAG_ALL_INTERFACE_CLASSES 1u
#define CM_NOTIFY_FILTER_FLAG_ALL_DEVICE_INSTANCES  2u

#define PAGE_STRIDE 0x4000u

typedef struct {
    DWORD cbSize;
    DWORD Flags;
    DWORD FilterType;
    DWORD Reserved;
    union {
        struct {
            GUID ClassGuid;
        } DeviceInterface;
        struct {
            HANDLE hTarget;
        } DeviceHandle;
        struct {
            WCHAR InstanceId[200];
        } DeviceInstance;
    } u;
} ZCmNotifyFilter;

_Static_assert(sizeof(ZCmNotifyFilter) == CM_NOTIFY_FILTER_SIZE, "CM_NOTIFY_FILTER size");
_Static_assert(offsetof(ZCmNotifyFilter, cbSize) == 0x00, "cbSize offset");
_Static_assert(offsetof(ZCmNotifyFilter, Flags) == 0x04, "Flags offset");
_Static_assert(offsetof(ZCmNotifyFilter, FilterType) == 0x08, "FilterType offset");
_Static_assert(offsetof(ZCmNotifyFilter, Reserved) == 0x0C, "Reserved offset");
_Static_assert(offsetof(ZCmNotifyFilter, u) == 0x10, "union offset");

typedef DWORD (CALLBACK *fn_CM_NOTIFY_CALLBACK)(HANDLE, PVOID, DWORD, PVOID, DWORD);
typedef DWORD (WINAPI *fn_CMP_Register_Notification)(
    const void *, PVOID, fn_CM_NOTIFY_CALLBACK, LPCWSTR, HANDLE *);
typedef DWORD (WINAPI *fn_CM_Register_Notification)(
    const void *, PVOID, fn_CM_NOTIFY_CALLBACK, HANDLE *);
typedef DWORD (WINAPI *fn_CM_Unregister_Notification)(HANDLE);

static const GUID kGuidDevinterfaceHid = {
    0x4D1E55B2u, 0xF16Fu, 0x11CFu, { 0x88, 0xCB, 0x00, 0x11, 0x11, 0x00, 0x00, 0x30 }
};

static volatile LONG g_cb_hits = 0;

static DWORD CALLBACK dummy_notify_cb(
    HANDLE hNotify,
    PVOID Context,
    DWORD Action,
    PVOID EventData,
    DWORD EventDataSize
) {
    (void)hNotify;
    (void)Context;
    (void)Action;
    (void)EventData;
    (void)EventDataSize;
    InterlockedIncrement(&g_cb_hits);
    return ERROR_SUCCESS;
}

static void init_unaligned_filter(
    BYTE buf[CM_NOTIFY_FILTER_SIZE + 2],
    DWORD filter_type,
    DWORD flags,
    const void *payload,
    size_t payload_len
) {
    memset(buf, 0xAA, CM_NOTIFY_FILTER_SIZE + 2);
    memset(buf + 1, 0, CM_NOTIFY_FILTER_SIZE);
    DWORD cb = CM_NOTIFY_FILTER_SIZE;
    memcpy(buf + 1 + 0x00, &cb, sizeof(cb));
    memcpy(buf + 1 + 0x04, &flags, sizeof(flags));
    memcpy(buf + 1 + 0x08, &filter_type, sizeof(filter_type));
    if (payload && payload_len > 0) {
        memcpy(buf + 1 + 0x10, payload, payload_len);
    }
}

int main(void) {
    HMODULE k32 = GetModuleHandleW(L"kernel32.dll");
    HMODULE cm = LoadLibraryW(L"cfgmgr32.dll");
    CHECK(k32 != NULL && cm != NULL);
    CHECK(is_port_builtin(k32) && is_port_builtin(cm));

    GET(cm, fn_CMP_Register_Notification, CMP_Register_Notification);
    GET(cm, fn_CM_Register_Notification, CM_Register_Notification);
    GET(cm, fn_CM_Unregister_Notification, CM_Unregister_Notification);

    /* All 12 withheld exports remain distinct stub thunks in cfgmgr32.dll (never called). */
    const char *withheld_names[] = {
        "CMP_GetBlockedDriverInfo",
        "CMP_Init_Detection",
        "CMP_RegisterServiceNotification",
        "CMP_Report_LogOn",
        "CM_Add_Driver_PackageW",
        "CM_Add_Driver_Package_ExW",
        "CM_Delete_Driver_PackageW",
        "CM_Delete_Driver_Package_ExW",
        "CM_Install_DevNodeW",
        "CM_Install_DevNode_ExW",
        "CM_Run_Detection",
        "CM_Run_Detection_Ex",
    };
    for (size_t i = 0; i < sizeof(withheld_names) / sizeof(withheld_names[0]); i++) {
        FARPROC fp = GetProcAddress(cm, withheld_names[i]);
        CHECK(fp != NULL);
        CHECK((void *)fp != (void *)pCMP_Register_Notification);
        CHECK((void *)fp != (void *)pCM_Register_Notification);
    }

    BYTE all_iface[CM_NOTIFY_FILTER_SIZE + 2];
    init_unaligned_filter(
        all_iface,
        CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE,
        CM_NOTIFY_FILTER_FLAG_ALL_INTERFACE_CLASSES,
        NULL,
        0
    );

    /* Negative: NULL or read-only notify_context fails with CR_FAILURE. */
    CHECK(pCMP_Register_Notification(all_iface + 1, NULL, dummy_notify_cb, NULL, NULL) == CR_FAILURE);

    void *ro_page = VirtualAlloc(NULL, PAGE_STRIDE, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(ro_page != NULL);
    DWORD old_prot = 0;
    CHECK(VirtualProtect(ro_page, PAGE_STRIDE, PAGE_READONLY, &old_prot));
    CHECK(pCMP_Register_Notification(all_iface + 1, NULL, dummy_notify_cb, NULL, (HANDLE *)ro_page) == CR_FAILURE);
    CHECK(VirtualFree(ro_page, 0, MEM_RELEASE));

    /* Negative: NULL filter or NULL callback rejected BEFORE reading client_name, clearing *out. */
    HANDLE out = (HANDLE)(uintptr_t)0xDEADULL;
    CHECK(pCMP_Register_Notification(NULL, NULL, dummy_notify_cb, (LPCWSTR)(uintptr_t)0x1000ULL, &out) == CR_INVALID_DATA);
    CHECK(out == NULL);

    out = (HANDLE)(uintptr_t)0xDEADULL;
    CHECK(pCMP_Register_Notification(all_iface + 1, NULL, NULL, (LPCWSTR)(uintptr_t)0x1000ULL, &out) == CR_INVALID_DATA);
    CHECK(out == NULL);

    /* Negative: non-executable callback rejected with CR_INVALID_DATA. */
    BYTE non_exec_cb[16];
    memset(non_exec_cb, 0xC3, sizeof(non_exec_cb));
    out = (HANDLE)(uintptr_t)0xDEADULL;
    CHECK(pCMP_Register_Notification(all_iface + 1, NULL, (fn_CM_NOTIFY_CALLBACK)(void *)non_exec_cb, NULL, &out) == CR_INVALID_DATA);
    CHECK(out == NULL);

    /* Negative: malformed filters rejected with CR_INVALID_DATA and *out cleared. */
    ZCmNotifyFilter bad;
    memset(&bad, 0, sizeof(bad));
    out = (HANDLE)(uintptr_t)0xDEADULL;
    CHECK(pCMP_Register_Notification(&bad, NULL, dummy_notify_cb, NULL, &out) == CR_INVALID_DATA);
    CHECK(out == NULL);

    bad.cbSize = CM_NOTIFY_FILTER_SIZE;
    bad.Reserved = 1u;
    CHECK(pCMP_Register_Notification(&bad, NULL, dummy_notify_cb, NULL, &out) == CR_INVALID_DATA);
    bad.Reserved = 0u;

    bad.Flags = 4u;
    CHECK(pCMP_Register_Notification(&bad, NULL, dummy_notify_cb, NULL, &out) == CR_INVALID_DATA);

    bad.FilterType = CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE;
    bad.Flags = CM_NOTIFY_FILTER_FLAG_ALL_INTERFACE_CLASSES;
    bad.u.DeviceInterface.ClassGuid = kGuidDevinterfaceHid;
    CHECK(pCMP_Register_Notification(&bad, NULL, dummy_notify_cb, NULL, &out) == CR_INVALID_DATA);

    memset(&bad, 0, sizeof(bad));
    bad.cbSize = CM_NOTIFY_FILTER_SIZE;
    bad.FilterType = CM_NOTIFY_FILTER_TYPE_DEVICEINSTANCE;
    bad.Flags = CM_NOTIFY_FILTER_FLAG_ALL_DEVICE_INSTANCES;
    bad.u.DeviceInstance.InstanceId[0] = L'H';
    CHECK(pCMP_Register_Notification(&bad, NULL, dummy_notify_cb, NULL, &out) == CR_INVALID_DATA);

    memset(&bad, 0, sizeof(bad));
    bad.cbSize = CM_NOTIFY_FILTER_SIZE;
    bad.FilterType = CM_NOTIFY_FILTER_TYPE_DEVICEINSTANCE;
    for (size_t i = 0; i < 200; i++) {
        bad.u.DeviceInstance.InstanceId[i] = L'A';
    }
    CHECK(pCMP_Register_Notification(&bad, NULL, dummy_notify_cb, NULL, &out) == CR_INVALID_DATA);

    memset(&bad, 0, sizeof(bad));
    bad.cbSize = CM_NOTIFY_FILTER_SIZE;
    bad.FilterType = CM_NOTIFY_FILTER_TYPE_DEVICEHANDLE;
    bad.u.DeviceHandle.hTarget = (HANDLE)(uintptr_t)0x123456ULL;
    CHECK(pCMP_Register_Notification(&bad, NULL, dummy_notify_cb, NULL, &out) == CR_INVALID_DATA);

    /* Negative + boundary: PAGE_NOACCESS client_name fails with CR_FAILURE, while a
       NUL-terminated string ending right before PAGE_NOACCESS succeeds. */
    void *pair = VirtualAlloc(NULL, PAGE_STRIDE * 2u, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    CHECK(pair != NULL);
    BYTE *guard = (BYTE *)pair + PAGE_STRIDE;
    CHECK(VirtualProtect(guard, PAGE_STRIDE, PAGE_NOACCESS, &old_prot));

    out = (HANDLE)(uintptr_t)0xDEADULL;
    CHECK(pCMP_Register_Notification(all_iface + 1, NULL, dummy_notify_cb, (LPCWSTR)(void *)guard, &out) == CR_FAILURE);
    CHECK(out == NULL);

    BYTE *near_end = guard - 12;
    for (size_t i = 0; i < 6; i++) {
        WCHAR ch = L'Z';
        memcpy(near_end + i * 2, &ch, sizeof(ch));
    }
    out = (HANDLE)(uintptr_t)0xDEADULL;
    CHECK(pCMP_Register_Notification(all_iface + 1, NULL, dummy_notify_cb, (LPCWSTR)(void *)near_end, &out) == CR_FAILURE);
    CHECK(out == NULL);

    WCHAR nul = 0;
    memcpy(near_end + 10, &nul, sizeof(nul));
    CHECK(pCMP_Register_Notification(all_iface + 1, NULL, dummy_notify_cb, (LPCWSTR)(void *)near_end, &out) == CR_SUCCESS);
    CHECK(out != NULL);
    CHECK(pCM_Unregister_Notification(out) == CR_SUCCESS);
    CHECK(pCM_Unregister_Notification(out) == CR_INVALID_DATA);
    CHECK(VirtualFree(pair, 0, MEM_RELEASE));

    /* Positive: unaligned filter, unaligned notify_context, odd-aligned client_name,
       empty client_name, NULL client_name, and overlong (> 0x104 WCHAR) client_name. */
    static const WCHAR client_lit[] = L"zero_cfgmgr32_retail";
    BYTE odd_name[sizeof(client_lit) + 2];
    memset(odd_name, 0x55, sizeof(odd_name));
    memcpy(odd_name + 1, client_lit, sizeof(client_lit));

    WCHAR long_name[300];
    for (size_t i = 0; i < 299; i++) {
        long_name[i] = L'N';
    }
    long_name[299] = 0;

    BYTE hid_iface[CM_NOTIFY_FILTER_SIZE + 2];
    init_unaligned_filter(
        hid_iface,
        CM_NOTIFY_FILTER_TYPE_DEVICEINTERFACE,
        0u,
        &kGuidDevinterfaceHid,
        sizeof(kGuidDevinterfaceHid)
    );

    BYTE all_inst[CM_NOTIFY_FILTER_SIZE + 2];
    init_unaligned_filter(
        all_inst,
        CM_NOTIFY_FILTER_TYPE_DEVICEINSTANCE,
        CM_NOTIFY_FILTER_FLAG_ALL_DEVICE_INSTANCES,
        NULL,
        0
    );

    static const WCHAR inst_lit[] = L"HID\\VID_054C&PID_0CE6\\0001";
    BYTE spec_inst[CM_NOTIFY_FILTER_SIZE + 2];
    init_unaligned_filter(
        spec_inst,
        CM_NOTIFY_FILTER_TYPE_DEVICEINSTANCE,
        0u,
        inst_lit,
        sizeof(inst_lit)
    );

    struct {
        const BYTE *filter;
        LPCWSTR client_name;
    } cases[] = {
        { all_iface + 1, NULL },
        { hid_iface + 1, (LPCWSTR)(void *)(odd_name + 1) },
        { all_inst + 1, L"" },
        { spec_inst + 1, long_name },
    };

    for (size_t i = 0; i < sizeof(cases) / sizeof(cases[0]); i++) {
        BYTE raw_h[sizeof(HANDLE) + 2];
        memset(raw_h, 0xCC, sizeof(raw_h));
        HANDLE *unaligned_out = (HANDLE *)(void *)(raw_h + 1);
        CHECK(pCMP_Register_Notification(
            cases[i].filter,
            (PVOID)(uintptr_t)(0x100u + i),
            dummy_notify_cb,
            cases[i].client_name,
            unaligned_out
        ) == CR_SUCCESS);
        CHECK(raw_h[0] == 0xCC && raw_h[sizeof(raw_h) - 1] == 0xCC);
        HANDLE h = NULL;
        memcpy(&h, unaligned_out, sizeof(h));
        CHECK(h != NULL);
        CHECK(pCM_Unregister_Notification(h) == CR_SUCCESS);
        CHECK(pCM_Unregister_Notification(h) == CR_INVALID_DATA);
    }
    CHECK(all_iface[0] == 0xAA && all_iface[CM_NOTIFY_FILTER_SIZE + 1] == 0xAA);
    CHECK(hid_iface[0] == 0xAA && hid_iface[CM_NOTIFY_FILTER_SIZE + 1] == 0xAA);
    CHECK(all_inst[0] == 0xAA && all_inst[CM_NOTIFY_FILTER_SIZE + 1] == 0xAA);
    CHECK(spec_inst[0] == 0xAA && spec_inst[CM_NOTIFY_FILTER_SIZE + 1] == 0xAA);
    CHECK(odd_name[0] == 0x55 && odd_name[sizeof(odd_name) - 1] == 0x55);

    /* Interop: simultaneous handles from CMP_Register_Notification and CM_Register_Notification
       receive distinct tokens and both unregister cleanly via CM_Unregister_Notification. */
    HANDLE h_cmp = NULL;
    HANDLE h_cm = NULL;
    CHECK(pCMP_Register_Notification(all_iface + 1, NULL, dummy_notify_cb, client_lit, &h_cmp) == CR_SUCCESS);
    CHECK(pCM_Register_Notification(all_iface + 1, NULL, dummy_notify_cb, &h_cm) == CR_SUCCESS);
    CHECK(h_cmp != NULL && h_cm != NULL && h_cmp != h_cm);
    CHECK(pCM_Unregister_Notification(h_cmp) == CR_SUCCESS);
    CHECK(pCM_Unregister_Notification(h_cm) == CR_SUCCESS);
    CHECK(pCM_Unregister_Notification(h_cmp) == CR_INVALID_DATA);
    CHECK(pCM_Unregister_Notification(h_cm) == CR_INVALID_DATA);

    CHECK(FreeLibrary(cm));
    puts("PASS zero_cfgmgr32_retail");
    return 0;
}
