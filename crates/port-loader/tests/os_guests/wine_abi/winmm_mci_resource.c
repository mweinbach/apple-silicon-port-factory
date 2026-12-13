// Port-runner-only guest for wine12_fixture_mci_rc.dll. Refuse non-synthetic
// WinMM images and preexisting registry keys. Remove only our volatile alias.
#undef _WIN32_WINNT
#include "check.h"
#include <mmsystem.h>
#include <mmddk.h>
#include <stddef.h>

#define ELEMENT_NUMBER 0xf1230042u
#define PRIVATE_TEST (MCI_USER_MESSAGES + 11)
#define DRV_TEST (DRV_USER + 110)
#define COOKIE ((DWORD_PTR)0x123456789abcdefULL)
#define GET(name, type)                                \
    type p_##name = (void *)GetProcAddress(mm, #name); \
    CHECK(p_##name)
#define BIND(name) GET(name, __typeof__(&name))

static const WCHAR alias[] = L"PFMci12Resource";
static const WCHAR driver[] = L"wine12_fixture_mci_rc.dll";
static const WCHAR root[] = L"Software\\Microsoft\\Windows NT\\CurrentVersion\\MCI";

static BOOL synthetic(HMODULE lib) {
    const IMAGE_DOS_HEADER *dos = (const void *)lib;
    if (dos->e_magic != IMAGE_DOS_SIGNATURE || dos->e_lfanew != 0x80)
        return FALSE;
    const IMAGE_NT_HEADERS64 *nt = (void *)((BYTE *)lib + dos->e_lfanew);
    const IMAGE_SECTION_HEADER *sections = IMAGE_FIRST_SECTION(nt);
    return nt->Signature == IMAGE_NT_SIGNATURE && nt->FileHeader.NumberOfSections == 2 &&
           nt->OptionalHeader.FileAlignment == 4096 && nt->OptionalHeader.AddressOfEntryPoint == 0 &&
           !memcmp(sections[0].Name, ".rdata", 6) && !memcmp(sections[1].Name, ".text", 5);
}

static BOOL one_message(UINT id) {
    MSG message;
    return PeekMessageW(&message, NULL, MM_MCINOTIFY, MM_MCINOTIFY, PM_REMOVE) &&
           message.wParam == MCI_NOTIFY_SUCCESSFUL && message.lParam == (LPARAM)id &&
           !PeekMessageW(&message, NULL, MM_MCINOTIFY, MM_MCINOTIFY, PM_REMOVE);
}

typedef HDRVR(WINAPI *open_a)(LPCSTR, LPCSTR, LPARAM);
typedef HDRVR(WINAPI *open_w)(LPCWSTR, LPCWSTR, LPARAM);
typedef LRESULT(WINAPI *send_fn)(HDRVR, UINT, LPARAM, LPARAM);
typedef LRESULT(WINAPI *close_fn)(HDRVR, LPARAM, LPARAM);
typedef HMODULE(WINAPI *module_fn)(HDRVR);
typedef DWORD(WINAPI *flags_fn)(HDRVR);
typedef DWORD(WINAPI *counts_fn)(void);

static int exercise(HMODULE mm, HMODULE module) {
    counts_fn counts = (void *)GetProcAddress(module, "ProbeState");
    CHECK(counts && counts() == 0);
    counts_fn table = (void *)GetProcAddress(module, "ProbeTable");
    CHECK(table);
    BIND(mciSendCommandA);
    BIND(mciSendCommandW);
    BIND(mciSendStringA);
    BIND(mciSendStringW);
    BIND(mciGetDeviceIDFromElementIDA);
    BIND(mciGetDeviceIDFromElementIDW);
    BIND(mciGetDeviceIDA);
    BIND(mciGetDriverData);
    BIND(mciLoadCommandResource);
    BIND(mciFreeCommandResource);
    GET(OpenDriverA, open_a);
    GET(OpenDriver, open_w);
    GET(DrvOpenA, open_a);
    GET(DrvOpen, open_w);
    GET(SendDriverMessage, send_fn);
    GET(DrvSendMessage, send_fn);
    GET(CloseDriver, close_fn);
    GET(DrvClose, close_fn);
    GET(GetDriverModuleHandle, module_fn);
    GET(DrvGetModuleHandle, module_fn);
    GET(GetDriverFlags, flags_fn);

    CHECK((p_mciLoadCommandResource(module, MAKEINTRESOURCEW(1234), MCI_DEVTYPE_OTHER) & 0xffffu) == 0xffffu);
    CHECK((p_mciLoadCommandResource(module, MAKEINTRESOURCEW(8), MCI_DEVTYPE_OTHER) & 0xffffu) == 0xffffu);
    CHECK(!p_mciFreeCommandResource(0));
    BYTE raw[sizeof(MCI_OPEN_PARMSA) + 2];
    memset(raw, 0xcd, sizeof(raw));
    MCI_OPEN_PARMSA *p = (void *)(raw + 1);
    p->lpstrDeviceType = "PFMci12Resource";
    p->lpstrElementName = (LPCSTR)(UINT_PTR)17;
    p->lpstrAlias = "probe";
    DWORD flags = MCI_OPEN_TYPE | MCI_OPEN_ELEMENT | MCI_OPEN_ELEMENT_ID | MCI_OPEN_ALIAS | MCI_WAIT;
    CHECK(p_mciSendCommandA(0, MCI_OPEN, flags, (DWORD_PTR)p) == MCIERR_FILE_NOT_FOUND);
    CHECK(!p_mciGetDeviceIDA("probe") && !p_mciGetDeviceIDFromElementIDW(17, alias));
    CHECK(counts() == 0x01020201);
    CHECK(table() && !p_mciFreeCommandResource(table()));
    p->lpstrElementName = (LPCSTR)(UINT_PTR)ELEMENT_NUMBER;
    CHECK(!p_mciSendCommandA(0, MCI_OPEN, flags, (DWORD_PTR)p));
    UINT id = p->wDeviceID;
    CHECK(id && p_mciGetDeviceIDA("PrObE") == id);
    CHECK(raw[0] == 0xcd && raw[sizeof(raw) - 1] == 0xcd);
    CHECK(p_mciGetDeviceIDFromElementIDW(ELEMENT_NUMBER, alias) == id);
    CHECK(p_mciGetDeviceIDFromElementIDA(ELEMENT_NUMBER, "pfmci12resource") == id);
    CHECK(!p_mciGetDeviceIDFromElementIDA(ELEMENT_NUMBER, "probe"));
    CHECK(!p_mciGetDeviceIDFromElementIDW(ELEMENT_NUMBER, NULL));
    CHECK(p_mciGetDriverData(id) == COOKIE);

    MCI_STATUS_PARMS *status = (void *)p;
    status->dwReturn = ~(DWORD_PTR)0;
    status->dwItem = MCI_STATUS_MODE;
    CHECK(!p_mciSendCommandW(id, MCI_STATUS, MCI_STATUS_ITEM, (DWORD_PTR)status));
    CHECK(status->dwReturn == MCI_MODE_STOP);
    MCI_GETDEVCAPS_PARMS *caps = (void *)p;
    caps->dwItem = MCI_GETDEVCAPS_DEVICE_TYPE;
    CHECK(!p_mciSendCommandA(id, MCI_GETDEVCAPS, MCI_GETDEVCAPS_ITEM, (DWORD_PTR)caps));
    CHECK(caps->dwReturn == MCI_DEVTYPE_OTHER && caps->dwItem == MCI_GETDEVCAPS_DEVICE_TYPE);
    CHAR text[80];
    WCHAR wide[80];
    CHECK(!p_mciSendStringA("status probe mode", text, sizeof(text), NULL) && !strcmp(text, "stopped"));
    CHECK(!p_mciSendStringW(L"status probe position notify", wide, 80, NULL) && !wcscmp(wide, L"01:02:03"));
    CHECK(one_message(id));
    CHECK(!p_mciSendStringW(L"inspect probe state", wide, 80, NULL) && !wcscmp(wide, L"stopped"));
    CHECK(!p_mciSendStringA("inspect probe label", text, sizeof(text), NULL) &&
          !strcmp(text, "Fixture ready"));
    status->dwItem = MCI_STATUS_LENGTH;
    CHECK(!p_mciSendCommandA(id, MCI_STATUS, MCI_STATUS_ITEM, (DWORD_PTR)status));
    CHECK(status->dwReturn == 7);
    CHECK(!p_mciSendStringA("capability probe device type", text, sizeof(text), NULL) &&
          !strcmp(text, "other"));
    MCI_INFO_PARMSA info = {.lpstrReturn = text, .dwRetSize = sizeof(text)};
    CHECK(!p_mciSendCommandA(id, MCI_INFO, MCI_INFO_PRODUCT, (DWORD_PTR)&info));
    CHECK(!strcmp(text, "Synthetic MCI"));
    CHECK(p_mciSendCommandW(id, PRIVATE_TEST, 0x1ffff0000ULL, 0x233445566ULL) == MCIERR_OUTOFRANGE);
    MCI_GENERIC_PARMS generic = {0};
    CHECK(!p_mciSendCommandW(id, MCI_CLOSE, MCI_NOTIFY, (DWORD_PTR)&generic));
    CHECK(one_message(id));
    CHECK(!p_mciGetDeviceIDFromElementIDW(ELEMENT_NUMBER, alias) && !p_mciGetDriverData(id));
    CHECK(counts() == 0x02040402);
    CHECK(!p_mciFreeCommandResource(table()));

    HDRVR direct[] = {
        p_OpenDriver(driver, NULL, 0),
        p_DrvOpenA("PFMci12Resource", "MCI", 0),
        p_OpenDriverA("wine12_fixture_mci_rc.dll", NULL, 0),
        p_DrvOpen(alias, L"MCI", 0),
    };
    for (unsigned i = 0; i < 4; ++i) {
        HDRVR drv = direct[i];
        CHECK(drv && p_GetDriverFlags(drv) == 0x80000000u);
        CHECK(p_GetDriverModuleHandle(drv) == module && p_DrvGetModuleHandle(drv) == module);
        send_fn send = i & 1 ? p_DrvSendMessage : p_SendDriverMessage;
        CHECK((DWORD_PTR)send(drv, DRV_TEST, (LPARAM)COOKIE, (LPARAM)~COOKIE) == (COOKIE ^ 0x5a));
        close_fn close = i & 1 ? p_DrvClose : p_CloseDriver;
        CHECK(close(drv, 0, 0) == 1 && !p_GetDriverFlags(drv));
        CHECK(!send(drv, DRV_TEST, (LPARAM)COOKIE, (LPARAM)~COOKIE) && !close(drv, 0, 0));
    }
    CHECK(counts() == 0x03080803);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE mm = LoadLibraryW(L"winmm.dll");
    CHECK(mm && synthetic(mm));
    HKEY key = NULL;
    CHECK(RegOpenKeyExW(HKEY_LOCAL_MACHINE, root, 0, KEY_QUERY_VALUE, &key) == ERROR_FILE_NOT_FOUND);
    HMODULE fixture = LoadLibraryW(driver);
    CHECK(fixture);
    DWORD disp = 0;
    CHECK(!RegCreateKeyExW(HKEY_LOCAL_MACHINE, root, 0, NULL, REG_OPTION_VOLATILE, KEY_SET_VALUE, NULL, &key,
                           &disp));
    CHECK(disp == REG_CREATED_NEW_KEY);
    int result = 1;
    if (!RegSetValueExW(key, alias, 0, REG_SZ, (const BYTE *)driver, sizeof(driver))) {
        result = exercise(mm, fixture);
        if (RegDeleteValueW(key, alias))
            result = 1;
    }
    if (RegCloseKey(key) || RegDeleteKeyW(HKEY_LOCAL_MACHINE, root))
        result = 1;
    if (!FreeLibrary(fixture))
        result = 1;
    CHECK(!result);
    puts("winmm_mci_resource OK");
    return 0;
}
