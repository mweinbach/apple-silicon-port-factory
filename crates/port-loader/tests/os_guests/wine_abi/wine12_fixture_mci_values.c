// Memory-only MCI test driver. Uses private commands defined in fixture.rc.
#include <windows.h>
#include <mmsystem.h>
#include <mmddk.h>
#include <stddef.h>

#define SESSION ((DWORD_PTR)0x123456789abULL)
#define CALCULATE (MCI_USER_MESSAGES + 1)
#define EXTEND (MCI_USER_MESSAGES + 2)
#define UNEXPECTED (MCI_USER_MESSAGES + 3)
#pragma pack(push, 1)
struct calculate {
    DWORD_PTR callback;
    LONG result;
    DWORD first, second, scale;
};
struct extend {
    DWORD_PTR callback;
    DWORD_PTR result;
    DWORD value;
};
#pragma pack(pop)
_Static_assert(sizeof(struct calculate) == 24 && offsetof(struct calculate, first) == 12, "MCI_INTEGER");
_Static_assert(sizeof(struct extend) == 20 && offsetof(struct extend, value) == 16, "MCI_INTEGER64");

static __typeof__(&mciLoadCommandResource) load_table;
static __typeof__(&mciFreeCommandResource) free_table;
static __typeof__(&mciDriverNotify) notify;
static UINT table, calls, opened, closed, errors;
static HMODULE self_image;

__declspec(dllexport) DWORD WINAPI ProbeState(void) {
    return (opened << 24) | (closed << 16) | (calls << 8) | errors;
}

__declspec(dllexport) LRESULT CALLBACK DriverProc(DWORD_PTR id, HDRVR driver, UINT msg, LPARAM arg1,
                                                  LPARAM arg2) {
    const DWORD flags = (DWORD)arg1;
    if (!driver)
        return 0;
    switch (msg) {
    case DRV_LOAD: {
        HMODULE mm = GetModuleHandleW(L"winmm.dll");
        self_image = GetModuleHandleW(L"wine12_fixture_mci_values.dll");
        load_table = (void *)GetProcAddress(mm, "mciLoadCommandResource");
        free_table = (void *)GetProcAddress(mm, "mciFreeCommandResource");
        notify = (void *)GetProcAddress(mm, "mciDriverNotify");
        return self_image && load_table && free_table && notify;
    }
    case DRV_ENABLE:
    case DRV_DISABLE:
    case DRV_FREE:
        return 1;
    case DRV_OPEN: {
        if (!arg2)
            return (LRESULT)SESSION;
        MCI_OPEN_DRIVER_PARMS *params = (void *)arg2;
        table = load_table(self_image, MAKEINTRESOURCEW(9), MCI_DEVTYPE_OTHER);
        if (!params->wDeviceID || (table & 0xffffu) == 0xffffu)
            return 0;
        params->wCustomCommandTable = table;
        params->wType = MCI_DEVTYPE_OTHER;
        ++opened;
        return params->wDeviceID;
    }
    case DRV_CLOSE:
        if (id != SESSION) {
            if (!free_table(table))
                ++errors;
            ++closed;
        }
        return 1;
    }

    if (id == SESSION || !id || !arg2)
        return MCIERR_INVALID_DEVICE_ID;
    switch (msg) {
    case MCI_OPEN_DRIVER: {
        MCI_OPEN_PARMSW *params = (void *)arg2;
        if (flags != (MCI_OPEN_TYPE | MCI_OPEN_ALIAS | MCI_WAIT) || params->wDeviceID != id ||
            params->lpstrElementName || lstrcmpW(params->lpstrDeviceType, L"PFMci12Values") ||
            lstrcmpW(params->lpstrAlias, L"tokens"))
            return MCIERR_DRIVER_INTERNAL;
        return 0;
    }
    case MCI_CLOSE_DRIVER:
        return 0;
    case CALCULATE: {
        struct calculate *p = (void *)arg2;
        ++calls;
        if (flags == (0xf00 | MCI_WAIT) && p->first == 1 && p->second == 4 && p->scale == 2) {
            p->result = -10;
        } else if (flags == (0x200 | MCI_NOTIFY) && !p->first && p->second == 7 && !p->scale) {
            p->result = 7;
            if (!notify((HWND)p->callback, (UINT)id, MCI_NOTIFY_SUCCESSFUL))
                return MCIERR_DRIVER_INTERNAL;
        } else {
            return MCIERR_DRIVER_INTERNAL;
        }
        return MCI_INTEGER_RETURNED;
    }
    case EXTEND: {
        struct extend *p = (void *)arg2;
        ++calls;
        if (flags != 0x100 || p->value != 23)
            return MCIERR_DRIVER_INTERNAL;
        p->result = 0x100000000ULL + p->value;
        return 0;
    }
    case UNEXPECTED:
        ++errors;
        return MCIERR_DRIVER_INTERNAL;
    default:
        return MCIERR_UNSUPPORTED_FUNCTION;
    }
}
