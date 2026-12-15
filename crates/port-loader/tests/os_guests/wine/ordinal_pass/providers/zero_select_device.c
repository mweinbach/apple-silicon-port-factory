#undef _WIN32_WINNT
#include "check.h"
#include <setupapi.h>

// Use only SDK prototypes. The hook drives guest buttons, including a
// reentrant list destruction before the dialog returns to SetupAPI.
#define DECLARE(name) static __typeof__(&name) p##name
#define BIND(mod, name) do { \
    p##name = (__typeof__(&name))(void *)GetProcAddress(mod, #name); \
    CHECK(p##name); \
} while (0)
DECLARE(SetupDiSelectDevice);
DECLARE(SetupDiCallClassInstaller);
DECLARE(SetupDiCreateDeviceInfoList);
DECLARE(SetupDiCreateDeviceInfoW);
DECLARE(SetupDiDestroyDeviceInfoList);
DECLARE(SetupDiSetDeviceInstallParamsW);
DECLARE(SetupDiBuildDriverInfoList);
DECLARE(SetupDiDestroyDriverInfoList);
DECLARE(SetupDiGetSelectedDriverW);
DECLARE(SetupSetNonInteractiveMode);
DECLARE(SetWindowsHookExW);
DECLARE(UnhookWindowsHookEx);
DECLARE(CallNextHookEx);
DECLARE(GetDlgItem);
DECLARE(GetWindowTextW);
DECLARE(PostMessageW);

static HDEVINFO set;
static SP_DEVINFO_DATA dev = { sizeof(dev) };
static unsigned shown, action, errors;

static LRESULT CALLBACK on_message(int code, WPARAM wp, LPARAM lp) {
    const CWPSTRUCT *msg = (const CWPSTRUCT *)lp;
    if (code >= 0 && msg && msg->message == WM_SHOWWINDOW && msg->wParam) {
        HWND label = pGetDlgItem(msg->hwnd, 0xffff);
        if (label) {
            WCHAR body[512] = {0};
            pGetWindowTextW(label, body, 512);
            ++shown;
            if (!wcsstr(body, shown == 1 ? L"First driver" : L"Second driver")) ++errors;
            int id = IDYES;
            if (action == 1 && shown == 1) id = IDNO;
            if (action == 2) id = IDCANCEL;
            if (action == 3 && !pSetupDiDestroyDriverInfoList(set, &dev, SPDIT_CLASSDRIVER)) ++errors;
            if (action == 4) {
                if (pSetupDiSelectDevice(set, &dev) || GetLastError() != ERROR_BUSY) ++errors;
            }
            HWND button = pGetDlgItem(msg->hwnd, id);
            if (!button || !pPostMessageW(button, BM_CLICK, 0, 0)) {
                ++errors;
                pPostMessageW(msg->hwnd, WM_CLOSE, 0, 0);
            }
        }
    }
    return pCallNextHookEx(NULL, code, wp, lp);
}

int main(void) {
    HMODULE s = LoadLibraryW(L"setupapi.dll"), u = LoadLibraryW(L"user32.dll");
    CHECK(s && u);
    BIND(s, SetupDiSelectDevice);
    BIND(s, SetupDiCallClassInstaller);
    BIND(s, SetupDiCreateDeviceInfoList);
    BIND(s, SetupDiCreateDeviceInfoW);
    BIND(s, SetupDiDestroyDeviceInfoList);
    BIND(s, SetupDiSetDeviceInstallParamsW);
    BIND(s, SetupDiBuildDriverInfoList);
    BIND(s, SetupDiDestroyDriverInfoList);
    BIND(s, SetupDiGetSelectedDriverW);
    BIND(s, SetupSetNonInteractiveMode);
    BIND(u, SetWindowsHookExW);
    BIND(u, UnhookWindowsHookEx);
    BIND(u, CallNextHookEx);
    BIND(u, GetDlgItem);
    BIND(u, GetWindowTextW);
    BIND(u, PostMessageW);
    CHECK(!pSetupDiSelectDevice(INVALID_HANDLE_VALUE, NULL));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);
    const GUID cls = {0xa1b2c3d4,0x1122,0x3344,{0x55,0x66,0x77,0x88,0x99,0xaa,0xbb,0xcc}};
    const char inf[] =
        "[Version]\r\nSignature=\"$Windows NT$\"\r\nClass=GuestSelect\r\n"
        "ClassGUID={a1b2c3d4-1122-3344-5566-778899aabbcc}\r\nProvider=Local\r\n"
        "[Manufacturer]\r\nMaker=Models,NTamd64\r\n[Models.NTamd64]\r\n"
        "\"First driver\"=First,ROOT\\SELECT1\r\n\"Second driver\"=Second,ROOT\\SELECT2\r\n"
        "[First.NTamd64]\r\n[Second.NTamd64]\r\n";
    SP_DEVINSTALL_PARAMS_W params = { sizeof(params) };
    params.Flags = DI_ENUMSINGLEINF | DI_SHOWCLASS;
    DWORD n = GetTempPathW(MAX_PATH, params.DriverPath);
    CHECK(n && n < MAX_PATH - 20);
    wcscpy(params.DriverPath + n, L"select-device.inf");
    HANDLE f = CreateFileW(params.DriverPath, GENERIC_WRITE, 0, NULL, CREATE_NEW, 0, NULL);
    CHECK(f != INVALID_HANDLE_VALUE);
    CHECK(WriteFile(f, inf, sizeof(inf)-1, &n, NULL) && n == sizeof(inf)-1);
    CHECK(CloseHandle(f));
    set = pSetupDiCreateDeviceInfoList(&cls, NULL);
    CHECK(set != INVALID_HANDLE_VALUE);
    CHECK(pSetupDiCreateDeviceInfoW(set, L"SELECTGUEST", &cls, NULL, NULL, DICD_GENERATE_ID, &dev));
    CHECK(!pSetupDiSelectDevice(set, (PSP_DEVINFO_DATA)(uintptr_t)1));
    for (int i = 0; i < 2; ++i) {
        PSP_DEVINFO_DATA scope = i ? &dev : NULL;
        CHECK(pSetupDiSetDeviceInstallParamsW(set, scope, &params));
        CHECK(pSetupDiBuildDriverInfoList(set, scope, SPDIT_CLASSDRIVER));
    }
    CHECK(!pSetupDiSelectDevice(set, &dev) && GetLastError() == 1459);
    HHOOK hook = pSetWindowsHookExW(WH_CALLWNDPROC, on_message, NULL, GetCurrentThreadId());
    CHECK(hook);
    BOOL old = pSetupSetNonInteractiveMode(TRUE);
    CHECK(!pSetupDiSelectDevice(set, &dev) && GetLastError() == 1459 && !shown);
    pSetupSetNonInteractiveMode(FALSE);
    SP_DRVINFO_DATA_W driver = { sizeof(driver) };
    action = 1;
    CHECK(pSetupDiCallClassInstaller(DIF_SELECTDEVICE, set, NULL) && shown == 2 && !errors);
    CHECK(pSetupDiGetSelectedDriverW(set, NULL, &driver) && !wcscmp(driver.Description, L"Second driver"));
    CHECK(!pSetupDiGetSelectedDriverW(set, &dev, &driver));
    shown = 0; action = 2;
    CHECK(!pSetupDiSelectDevice(set, NULL) && GetLastError() == ERROR_CANCELLED);
    CHECK(shown == 1 && pSetupDiGetSelectedDriverW(set, NULL, &driver));
    CHECK(!wcscmp(driver.Description, L"Second driver"));
    shown = 0; action = 4;
    memset(&dev.ClassGuid, 0, sizeof(GUID));
    CHECK(pSetupDiCallClassInstaller(DIF_SELECTDEVICE, set, &dev));
    CHECK(shown == 1 && !errors && !memcmp(&dev.ClassGuid, &cls, sizeof(cls)));
    CHECK(pSetupDiGetSelectedDriverW(set, &dev, &driver) && !wcscmp(driver.Description, L"First driver"));
    shown = 0; action = 3;
    CHECK(!pSetupDiSelectDevice(set, &dev) && shown == 1 && !errors);
    CHECK(!pSetupDiGetSelectedDriverW(set, &dev, &driver));
    CHECK(pUnhookWindowsHookEx(hook));
    pSetupSetNonInteractiveMode(old);
    CHECK(pSetupDiDestroyDeviceInfoList(set));
    CHECK(DeleteFileW(params.DriverPath));
    puts("PASS zero_select_device");
    return 0;
}
