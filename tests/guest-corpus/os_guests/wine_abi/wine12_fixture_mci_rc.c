// Project-owned, memory-only Win64 MCI fixture. No file I/O or devices.
#include <windows.h>
#include <mmsystem.h>
#include <mmddk.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

_Static_assert(sizeof(MCI_OPEN_DRIVER_PARMS) == 20, "Win64 MCI_OPEN_DRIVER_PARMS");
_Static_assert(offsetof(MCI_OPEN_DRIVER_PARMS, wType) == 16, "Driver type offset");
_Static_assert(sizeof(MCI_OPEN_PARMSW) == 36, "Win64 MCI_OPEN_PARMSW");
_Static_assert(offsetof(MCI_OPEN_PARMSW, lpstrElementName) == 20, "Element offset");

#define SESSION ((DWORD_PTR)0x1122334455667788ULL)
#define COOKIE ((DWORD_PTR)0x123456789abcdefULL)
#define ELEMENT_NUMBER 0xf1230042u
#define PRIVATE_TEST (MCI_USER_MESSAGES + 11)
#define DRV_TEST (DRV_USER + 110)

static __typeof__(&mciSetDriverData) set_data;
static __typeof__(&mciGetDriverData) get_data;
static __typeof__(&mciDriverNotify) post;
static __typeof__(&mciSendCommandW) command;
static UINT loads, opens, closes, frees, errors;
static UINT current_table;
static HMODULE self_image;
static __typeof__(&mciLoadCommandResource) load_table;
static __typeof__(&mciFreeCommandResource) free_table;
__declspec(dllexport) UINT WINAPI ProbeTable(void) {
    return current_table;
}

__declspec(dllexport) DWORD WINAPI ProbeState(void) {
    return (loads << 24) | (opens << 16) | (closes << 8) | frees | (errors ? 0x80000000u : 0);
}

static LRESULT notify(MCIDEVICEID device, DWORD flags, DWORD_PTR callback) {
    if ((flags & MCI_NOTIFY) && !post((HWND)callback, device, MCI_NOTIFY_SUCCESSFUL))
        return MCIERR_DRIVER_INTERNAL;
    return 0;
}

__declspec(dllexport) LRESULT CALLBACK DriverProc(DWORD_PTR id, HDRVR driver, UINT msg, LPARAM p1,
                                                  LPARAM p2) {
    const DWORD flags = (DWORD)p1;
    if (!driver)
        return 0;
    switch (msg) {
    case DRV_LOAD: {
        HMODULE mm = GetModuleHandleW(L"winmm.dll");
        set_data = (void *)GetProcAddress(mm, "mciSetDriverData");
        get_data = (void *)GetProcAddress(mm, "mciGetDriverData");
        post = (void *)GetProcAddress(mm, "mciDriverNotify");
        command = (void *)GetProcAddress(mm, "mciSendCommandW");
        self_image = GetModuleHandleW(L"wine12_fixture_mci_rc.dll");
        load_table = (void *)GetProcAddress(mm, "mciLoadCommandResource");
        free_table = (void *)GetProcAddress(mm, "mciFreeCommandResource");
        if (!self_image || !load_table || !free_table)
            return 0;
        loads++;
        return set_data && get_data && post && command;
    }
    case DRV_ENABLE:
    case DRV_DISABLE:
        return 1;
    case DRV_FREE:
        frees++;
        return 1;
    case DRV_OPEN: {
        opens++;
        if (!p2)
            return (LRESULT)SESSION;
        MCI_OPEN_DRIVER_PARMS *p = (void *)p2;
        if (!p->wDeviceID || !set_data(p->wDeviceID, COOKIE))
            return 0;
        current_table = load_table(self_image, MAKEINTRESOURCEW(7), MCI_DEVTYPE_OTHER);
        if ((current_table & 0xffffu) == 0xffffu)
            return 0;
        p->wCustomCommandTable = current_table;
        p->wType = MCI_DEVTYPE_OTHER;
        return p->wDeviceID;
    }
    case DRV_CLOSE:
        closes++;
        if (id != SESSION && !free_table(current_table))
            errors++;
        if (id != SESSION && (get_data((UINT)id) != COOKIE || !set_data((UINT)id, 0)))
            errors++;
        return 1;
    case DRV_TEST:
        return id == SESSION && (DWORD_PTR)p1 == COOKIE && (DWORD_PTR)p2 == ~COOKIE ? (LRESULT)(COOKIE ^ 0x5a)
                                                                                    : 0;
    }

    if (!id || id == SESSION || get_data((UINT)id) != COOKIE)
        return MCIERR_INVALID_DEVICE_ID;
    if (msg == PRIVATE_TEST) {
        return (DWORD_PTR)p1 == 0x1ffff0000ULL && (DWORD_PTR)p2 == 0x233445566ULL
                   ? (0x12340000u | MCIERR_OUTOFRANGE)
                   : MCIERR_DRIVER_INTERNAL;
    }
    if (!p2)
        return MCIERR_NULL_PARAMETER_BLOCK;
    switch (msg) {
    case MCI_OPEN_DRIVER: {
        MCI_OPEN_PARMSW *p = (void *)p2;
        if (p->wDeviceID != id ||
            flags != (MCI_OPEN_TYPE | MCI_OPEN_ELEMENT | MCI_OPEN_ELEMENT_ID | MCI_OPEN_ALIAS | MCI_WAIT))
            return MCIERR_DRIVER_INTERNAL;
        if (lstrcmpW(p->lpstrDeviceType, L"PFMci12Resource") || lstrcmpW(p->lpstrAlias, L"probe"))
            return MCIERR_INVALID_DEVICE_NAME;
        return (DWORD_PTR)p->lpstrElementName == ELEMENT_NUMBER ? 0 : MCIERR_FILE_NOT_FOUND;
    }
    case MCI_STATUS: {
        MCI_STATUS_PARMS *p = (void *)p2;
        if (command((UINT)id, MCI_CLOSE, 0, 0) != MCIERR_DEVICE_LOCKED)
            return MCIERR_DRIVER_INTERNAL;
        if (p->dwItem == MCI_STATUS_MODE) {
            p->dwReturn = MAKELONG(MCI_MODE_STOP, MCI_MODE_STOP);
            return MCI_RESOURCE_RETURNED;
        }
        if (p->dwItem == MCI_STATUS_LENGTH) {
            p->dwReturn = MAKELONG(7, 73);
            return MCI_RESOURCE_RETURNED | MCI_RESOURCE_DRIVER;
        }
        if (p->dwItem == MCI_STATUS_POSITION) {
            p->dwReturn = 0x030201;
            if (notify((UINT)id, flags, p->dwCallback))
                return MCIERR_DRIVER_INTERNAL;
            return MCI_COLONIZED3_RETURN;
        }
        return MCIERR_UNSUPPORTED_FUNCTION;
    }
    case MCI_GETDEVCAPS: {
        MCI_GETDEVCAPS_PARMS *p = (void *)p2;
        if (p->dwItem != MCI_GETDEVCAPS_DEVICE_TYPE)
            return MCIERR_UNSUPPORTED_FUNCTION;
        p->dwReturn = MAKELONG(MCI_DEVTYPE_OTHER, MCI_DEVTYPE_OTHER);
        return MCI_RESOURCE_RETURNED;
    }
    case MCI_INFO: {
        static const WCHAR name[] = L"Synthetic MCI";
        MCI_INFO_PARMSW *p = (void *)p2;
        if (p->dwRetSize < sizeof(name) / sizeof(*name))
            return MCIERR_PARAM_OVERFLOW;
        memcpy(p->lpstrReturn, name, sizeof(name));
        return 0;
    }
    case MCI_CLOSE_DRIVER:
        return notify((UINT)id, flags, ((MCI_GENERIC_PARMS *)p2)->dwCallback);
    default:
        return MCIERR_UNRECOGNIZED_COMMAND;
    }
}
