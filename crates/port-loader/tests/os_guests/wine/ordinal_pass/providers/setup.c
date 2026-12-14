// Synthetic SetupAPI queue, backup metadata, guest devnode state, and utility checks.
#undef _WIN32_WINNT
#include "check.h"
#include <setupapi.h>
#include <cfgmgr32.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress(lib, #name); CHECK(p##name)

typedef PVOID (WINAPI *fn_SetupInitDefaultQueueCallback)(HWND);
typedef VOID (WINAPI *fn_SetupTermDefaultQueueCallback)(PVOID);
typedef UINT (WINAPI *fn_SetupDefaultQueueCallback)(PVOID, UINT, UINT_PTR, UINT_PTR);
typedef HSPFILEQ (WINAPI *fn_SetupOpenFileQueue)(void);
typedef BOOL (WINAPI *fn_SetupCloseFileQueue)(HSPFILEQ);
typedef BOOL (WINAPI *fn_SetupSetFileQueueFlags)(HSPFILEQ, DWORD, DWORD);
typedef BOOL (WINAPI *fn_SetupQueueCopyA)(HSPFILEQ, PCSTR, PCSTR, PCSTR, PCSTR, PCSTR, PCSTR, PCSTR, DWORD);
typedef BOOL (WINAPI *fn_SetupQueueCopySectionW)(HSPFILEQ, PCWSTR, HINF, HINF, PCWSTR, DWORD);
typedef BOOL (WINAPI *fn_SetupScanFileQueue)(HSPFILEQ, DWORD, HWND, PSP_FILE_CALLBACK_A, PVOID, PDWORD);
typedef BOOL (WINAPI *fn_SetupGetBackupInformationA)(HSPFILEQ, PSP_BACKUP_QUEUE_PARAMS_A);
typedef BOOL (WINAPI *fn_SetupGetBackupInformationW)(HSPFILEQ, PSP_BACKUP_QUEUE_PARAMS_W);
typedef HINF (WINAPI *fn_SetupOpenInfFileW)(PCWSTR, PCWSTR, DWORD, PUINT);
typedef VOID (WINAPI *fn_SetupCloseInfFile)(HINF);

typedef HDEVINFO (WINAPI *fn_SetupDiCreateDeviceInfoList)(const GUID *, HWND);
typedef BOOL (WINAPI *fn_SetupDiDestroyDeviceInfoList)(HDEVINFO);
typedef BOOL (WINAPI *fn_SetupDiCreateDeviceInfoW)(HDEVINFO, PCWSTR, const GUID *, PCWSTR, HWND, DWORD, PSP_DEVINFO_DATA);
typedef BOOL (WINAPI *fn_SetupDiRegisterDeviceInfo)(HDEVINFO, PSP_DEVINFO_DATA, DWORD, PSP_DETSIG_CMPPROC, PVOID, PSP_DEVINFO_DATA);
typedef BOOL (WINAPI *fn_SetupDiRemoveDevice)(HDEVINFO, PSP_DEVINFO_DATA);
typedef BOOL (WINAPI *fn_SetupDiSetClassInstallParamsW)(HDEVINFO, PSP_DEVINFO_DATA, PSP_CLASSINSTALL_HEADER, DWORD);
typedef BOOL (WINAPI *fn_SetupDiChangeState)(HDEVINFO, PSP_DEVINFO_DATA);
typedef BOOL (WINAPI *fn_SetupDiUnremoveDevice)(HDEVINFO, PSP_DEVINFO_DATA);
typedef BOOL (WINAPI *fn_SetupDiCallClassInstaller)(DI_FUNCTION, HDEVINFO, PSP_DEVINFO_DATA);

typedef CONFIGRET (WINAPI *fn_CM_Get_DevNode_Status)(PULONG, PULONG, DEVINST, ULONG);
typedef CONFIGRET (WINAPI *fn_CM_Get_Device_IDW)(DEVINST, PWSTR, ULONG, ULONG);
typedef CONFIGRET (WINAPI *fn_CM_Get_HW_Prof_FlagsW)(DEVINSTID_W, ULONG, PULONG, ULONG);

typedef DWORD (WINAPI *fn_pSetupGuidFromString)(PCWSTR, LPGUID);
typedef DWORD (WINAPI *fn_pSetupStringFromGuid)(const GUID *, PWSTR, DWORD);
typedef BOOL (WINAPI *fn_pSetupIsGuidNull)(const GUID *);
typedef BOOL (WINAPI *fn_ConcatenatePaths)(PWSTR, PCWSTR, DWORD, PDWORD);
typedef PCWSTR (WINAPI *fn_MyGetFileTitle)(PCWSTR);
typedef DWORD (WINAPI *fn_GetSetFileTimestamp)(PCWSTR, PFILETIME, PFILETIME, PFILETIME, BYTE);
typedef LONG (WINAPI *fn_RegCreateKeyExW)(HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LONG (WINAPI *fn_RegSetValueExW)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG (WINAPI *fn_RegCloseKey)(HKEY);

static UINT CALLBACK scan_cb(PVOID ctx, UINT notification, UINT_PTR p1, UINT_PTR p2) {
    (void)p1;
    (void)p2;
    if (notification == SPFILENOTIFY_QUEUESCAN) {
        (*(DWORD *)ctx)++;
    }
    return NO_ERROR;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));

    HMODULE setup = LoadLibraryA("setupapi.dll");
    HMODULE cm = LoadLibraryA("cfgmgr32.dll");
    HMODULE adv = LoadLibraryA("advapi32.dll");
    CHECK(setup && cm && adv);

    GET(setup, fn_SetupInitDefaultQueueCallback, SetupInitDefaultQueueCallback);
    GET(setup, fn_SetupTermDefaultQueueCallback, SetupTermDefaultQueueCallback);
    GET(setup, fn_SetupDefaultQueueCallback, SetupDefaultQueueCallback);
    GET(setup, fn_SetupDefaultQueueCallback, SetupDefaultQueueCallbackA);
    GET(setup, fn_SetupOpenFileQueue, SetupOpenFileQueue);
    GET(setup, fn_SetupCloseFileQueue, SetupCloseFileQueue);
    GET(setup, fn_SetupSetFileQueueFlags, SetupSetFileQueueFlags);
    GET(setup, fn_SetupQueueCopyA, SetupQueueCopyA);
    GET(setup, fn_SetupQueueCopySectionW, SetupQueueCopySectionW);
    GET(setup, fn_SetupScanFileQueue, SetupScanFileQueue);
    GET(setup, fn_SetupScanFileQueue, SetupScanFileQueueA);
    GET(setup, fn_SetupGetBackupInformationA, SetupGetBackupInformationA);
    GET(setup, fn_SetupGetBackupInformationW, SetupGetBackupInformationW);
    GET(setup, fn_SetupOpenInfFileW, SetupOpenInfFileW);
    GET(setup, fn_SetupCloseInfFile, SetupCloseInfFile);

    GET(setup, fn_SetupDiCreateDeviceInfoList, SetupDiCreateDeviceInfoList);
    GET(setup, fn_SetupDiDestroyDeviceInfoList, SetupDiDestroyDeviceInfoList);
    GET(setup, fn_SetupDiCreateDeviceInfoW, SetupDiCreateDeviceInfoW);
    GET(setup, fn_SetupDiRegisterDeviceInfo, SetupDiRegisterDeviceInfo);
    GET(setup, fn_SetupDiRemoveDevice, SetupDiRemoveDevice);
    GET(setup, fn_SetupDiSetClassInstallParamsW, SetupDiSetClassInstallParamsW);
    GET(setup, fn_SetupDiChangeState, SetupDiChangeState);
    GET(setup, fn_SetupDiUnremoveDevice, SetupDiUnremoveDevice);
    GET(setup, fn_SetupDiCallClassInstaller, SetupDiCallClassInstaller);

    GET(cm, fn_CM_Get_DevNode_Status, CM_Get_DevNode_Status);
    GET(cm, fn_CM_Get_Device_IDW, CM_Get_Device_IDW);
    GET(cm, fn_CM_Get_HW_Prof_FlagsW, CM_Get_HW_Prof_FlagsW);

    GET(setup, fn_pSetupGuidFromString, pSetupGuidFromString);
    GET(setup, fn_pSetupStringFromGuid, pSetupStringFromGuid);
    GET(setup, fn_pSetupIsGuidNull, pSetupIsGuidNull);
    GET(setup, fn_ConcatenatePaths, ConcatenatePaths);
    GET(setup, fn_MyGetFileTitle, MyGetFileTitle);
    GET(setup, fn_GetSetFileTimestamp, GetSetFileTimestamp);
    GET(adv, fn_RegCreateKeyExW, RegCreateKeyExW);
    GET(adv, fn_RegSetValueExW, RegSetValueExW);
    GET(adv, fn_RegCloseKey, RegCloseKey);

    // 1. SetupDefaultQueueCallback & SetupScanFileQueue (ANSI aliases)
    CHECK((void *)pSetupDefaultQueueCallback == (void *)pSetupDefaultQueueCallbackA);
    CHECK((void *)pSetupScanFileQueue == (void *)pSetupScanFileQueueA);

    PVOID qctx = pSetupInitDefaultQueueCallback(NULL);
    CHECK(qctx != NULL);
    CHECK(pSetupDefaultQueueCallback(qctx, SPFILENOTIFY_STARTQUEUE, 0, 0) == FILEOP_DOIT);
    pSetupTermDefaultQueueCallback(qctx);

    HSPFILEQ q = pSetupOpenFileQueue();
    CHECK(q != INVALID_HANDLE_VALUE);
    CHECK(pSetupQueueCopyA(q, "C:\\src", NULL, "a.bin", NULL, NULL, "C:\\dst", "a.bin", 0));
    DWORD scan_calls = 0;
    DWORD scan_res = 0;
    CHECK(pSetupScanFileQueue(q, SPQ_SCAN_USE_CALLBACK, NULL, scan_cb, &scan_calls, &scan_res));
    CHECK(scan_calls == 1);

    // 2. SetupGetBackupInformationA/W with synthetic INF on guest temp dir
    WCHAR temp_dir[MAX_PATH];
    DWORD tlen = GetTempPathW(MAX_PATH, temp_dir);
    CHECK(tlen > 0 && tlen < MAX_PATH - 32);

    WCHAR inf_path[MAX_PATH];
    wcscpy(inf_path, temp_dir);
    CHECK(pConcatenatePaths(inf_path, L"wine_backup.inf", MAX_PATH, NULL));

    const char inf_text[] =
        "[Version]\r\n"
        "Signature=\"$Windows NT$\"\r\n"
        "[DestinationDirs]\r\n"
        "DefaultDestDir=10\r\n"
        "[SourceDisksNames]\r\n"
        "1=\"SynthDisk\"\r\n"
        "[SourceDisksFiles]\r\n"
        "sample.dat=1\r\n"
        "[CopyFilesSection]\r\n"
        "sample.dat\r\n";
    HANDLE hf = CreateFileW(inf_path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(hf != INVALID_HANDLE_VALUE);
    DWORD written = 0;
    CHECK(WriteFile(hf, inf_text, (DWORD)(sizeof(inf_text) - 1), &written, NULL));
    CloseHandle(hf);

    HINF hinf = pSetupOpenInfFileW(inf_path, NULL, INF_STYLE_WIN4, NULL);
    CHECK(hinf != INVALID_HANDLE_VALUE);
    CHECK(pSetupQueueCopySectionW(q, temp_dir, hinf, NULL, L"CopyFilesSection", 0));
    pSetupCloseInfFile(hinf);

    unsigned char bbuf_a[sizeof(SP_BACKUP_QUEUE_PARAMS_V1_A) + 8];
    memset(bbuf_a, 0, sizeof(bbuf_a));
    DWORD v1a_size = sizeof(SP_BACKUP_QUEUE_PARAMS_V1_A);
    memcpy(bbuf_a + 1, &v1a_size, sizeof(DWORD));
    CHECK(!pSetupGetBackupInformationA(q, (PSP_BACKUP_QUEUE_PARAMS_A)(bbuf_a + 1)));
    CHECK(GetLastError() == ERROR_NO_BACKUP);

    CHECK(pSetupSetFileQueueFlags(q, SPQ_FLAG_BACKUP_AWARE, SPQ_FLAG_BACKUP_AWARE));
    CHECK(pSetupGetBackupInformationA(q, (PSP_BACKUP_QUEUE_PARAMS_A)(bbuf_a + 1)));
    SP_BACKUP_QUEUE_PARAMS_V1_A got_a;
    memcpy(&got_a, bbuf_a + 1, sizeof(got_a));
    CHECK(got_a.cbSize == sizeof(SP_BACKUP_QUEUE_PARAMS_V1_A));
    CHECK(got_a.FilenameOffset > 0);
    CHECK(_stricmp(got_a.FullInfPath + got_a.FilenameOffset, "wine_backup.inf") == 0);

    unsigned char bbuf_w[sizeof(SP_BACKUP_QUEUE_PARAMS_V2_W) + 8];
    memset(bbuf_w, 0xCC, sizeof(bbuf_w));
    DWORD v2w_size = sizeof(SP_BACKUP_QUEUE_PARAMS_V2_W);
    memcpy(bbuf_w + 1, &v2w_size, sizeof(DWORD));
    CHECK(pSetupGetBackupInformationW(q, (PSP_BACKUP_QUEUE_PARAMS_W)(bbuf_w + 1)));
    SP_BACKUP_QUEUE_PARAMS_V2_W got_w;
    memcpy(&got_w, bbuf_w + 1, sizeof(got_w));
    CHECK(got_w.cbSize == sizeof(SP_BACKUP_QUEUE_PARAMS_V2_W));
    CHECK(_wcsicmp(got_w.FullInfPath + got_w.FilenameOffset, L"wine_backup.inf") == 0);
    CHECK(got_w.ReinstallInstance[0] == 0);

    DWORD bad_sz = 12;
    memcpy(bbuf_a + 1, &bad_sz, sizeof(DWORD));
    CHECK(!pSetupGetBackupInformationA(q, (PSP_BACKUP_QUEUE_PARAMS_A)(bbuf_a + 1)));
    CHECK(GetLastError() == ERROR_INVALID_USER_BUFFER);

    CHECK(pSetupCloseFileQueue(q));
    CHECK(!pSetupGetBackupInformationW(q, (PSP_BACKUP_QUEUE_PARAMS_W)(bbuf_w + 1)));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    // 3. SetupDiChangeState & SetupDiUnremoveDevice on synthetic guest devnode
    HKEY db_key = NULL, prof_key = NULL;
    DWORD cur_cfg = 1;
    CHECK(pRegCreateKeyExW(HKEY_LOCAL_MACHINE, L"SYSTEM\\CurrentControlSet\\Control\\IDConfigDB", 0, NULL, 0, KEY_ALL_ACCESS, NULL, &db_key, NULL) == 0);
    CHECK(pRegSetValueExW(db_key, L"CurrentConfig", 0, REG_DWORD, (const BYTE *)&cur_cfg, sizeof(cur_cfg)) == 0);
    pRegCloseKey(db_key);
    CHECK(pRegCreateKeyExW(HKEY_LOCAL_MACHINE, L"SYSTEM\\CurrentControlSet\\Control\\IDConfigDB\\Hardware Profiles\\0001", 0, NULL, 0, KEY_ALL_ACCESS, NULL, &prof_key, NULL) == 0);
    pRegCloseKey(prof_key);

    GUID cls = {0x22334455, 0x6677, 0x8899, {1, 2, 3, 4, 5, 6, 7, 8}};
    HDEVINFO set = pSetupDiCreateDeviceInfoList(&cls, NULL);
    CHECK(set != INVALID_HANDLE_VALUE);
    SP_DEVINFO_DATA dev;
    memset(&dev, 0, sizeof(dev));
    dev.cbSize = sizeof(dev);
    CHECK(pSetupDiCreateDeviceInfoW(set, L"WINEDEV", &cls, NULL, NULL, DICD_GENERATE_ID, &dev));
    CHECK(pSetupDiRegisterDeviceInfo(set, &dev, 0, NULL, NULL, NULL));

    CHECK(!pSetupDiChangeState(set, &dev));
    CHECK(GetLastError() == ERROR_NO_CLASSINSTALL_PARAMS);

    SP_PROPCHANGE_PARAMS prop;
    memset(&prop, 0, sizeof(prop));
    prop.ClassInstallHeader.cbSize = sizeof(SP_CLASSINSTALL_HEADER);
    prop.ClassInstallHeader.InstallFunction = DIF_PROPERTYCHANGE;
    prop.StateChange = DICS_DISABLE;
    prop.Scope = DICS_FLAG_CONFIGSPECIFIC;
    prop.HwProfile = 0;
    CHECK(pSetupDiSetClassInstallParamsW(set, &dev, &prop.ClassInstallHeader, sizeof(prop)));
    CHECK(pSetupDiCallClassInstaller(DIF_PROPERTYCHANGE, set, &dev));

    ULONG st = 0, prob = 0;
    CHECK(pCM_Get_DevNode_Status(&st, &prob, dev.DevInst, 0) == CR_SUCCESS);
    CHECK(prob == 0x16);

    WCHAR dev_id[256];
    CHECK(pCM_Get_Device_IDW(dev.DevInst, dev_id, 256, 0) == CR_SUCCESS);
    ULONG hw_flags = 0;
    CHECK(pCM_Get_HW_Prof_FlagsW(dev_id, 0, &hw_flags, 0) == CR_SUCCESS);
    CHECK((hw_flags & 1) == 1);

    SP_UNREMOVEDEVICE_PARAMS unrem;
    memset(&unrem, 0, sizeof(unrem));
    unrem.ClassInstallHeader.cbSize = sizeof(SP_CLASSINSTALL_HEADER);
    unrem.ClassInstallHeader.InstallFunction = DIF_UNREMOVE;
    unrem.Scope = DI_UNREMOVEDEVICE_CONFIGSPECIFIC;
    unrem.HwProfile = 0;
    CHECK(pSetupDiSetClassInstallParamsW(set, &dev, &unrem.ClassInstallHeader, sizeof(unrem)));
    CHECK(pSetupDiUnremoveDevice(set, &dev));
    CHECK(pCM_Get_DevNode_Status(&st, &prob, dev.DevInst, 0) == CR_SUCCESS && prob == 0);
    CHECK(pCM_Get_HW_Prof_FlagsW(dev_id, 0, &hw_flags, 0) == CR_SUCCESS && (hw_flags & 3) == 0);

    prop.StateChange = DICS_STOP;
    prop.Scope = DICS_FLAG_GLOBAL;
    CHECK(pSetupDiSetClassInstallParamsW(set, &dev, &prop.ClassInstallHeader, sizeof(prop)));
    CHECK(!pSetupDiChangeState(set, &dev) && GetLastError() == ERROR_INVALID_PARAMETER);

    CHECK(pSetupDiRemoveDevice(set, &dev));
    CHECK(pSetupDiDestroyDeviceInfoList(set));

    // 4. GUID, path, and timestamp utilities (including unaligned access)
    unsigned char graw[24];
    memset(graw, 0, sizeof(graw));
    CHECK(ppSetupGuidFromString(L"{12345678-9ABC-DEF0-1122-334455667788}", (LPGUID)(graw + 1)) == 0);
    CHECK(!ppSetupIsGuidNull((const GUID *)(graw + 1)));
    unsigned char wraw[84];
    memset(wraw, 0, sizeof(wraw));
    CHECK(ppSetupStringFromGuid((const GUID *)(graw + 1), (PWSTR)(wraw + 1), 38) == ERROR_INSUFFICIENT_BUFFER);
    CHECK(ppSetupStringFromGuid((const GUID *)(graw + 1), (PWSTR)(wraw + 1), 39) == 0);
    WCHAR gstr[40];
    memcpy(gstr, wraw + 1, 39 * sizeof(WCHAR));
    CHECK(wcscmp(gstr, L"{12345678-9ABC-DEF0-1122-334455667788}") == 0);
    GUID zguid;
    memset(&zguid, 0, sizeof(zguid));
    CHECK(ppSetupIsGuidNull(&zguid));
    CHECK(ppSetupGuidFromString(L"bad-guid", &zguid) == 1705);

    WCHAR pbuf[64];
    wcscpy(pbuf, L"C:\\Alpha\\");
    unsigned char req_raw[8];
    CHECK(!pConcatenatePaths(pbuf, L"\\Beta\\Item.inf", 8, (PDWORD)(req_raw + 1)));
    CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER);
    DWORD req = 0;
    memcpy(&req, req_raw + 1, sizeof(DWORD));
    CHECK(req == 23);
    CHECK(pConcatenatePaths(pbuf, L"\\Beta\\Item.inf", 64, &req));
    CHECK(wcscmp(pbuf, L"C:\\Alpha\\Beta\\Item.inf") == 0);
    CHECK(wcscmp(pMyGetFileTitle(pbuf), L"Item.inf") == 0);
    CHECK(pMyGetFileTitle(NULL) == NULL);

    FILETIME ft_c = {0}, ft_a = {0}, ft_w = {0};
    CHECK(pGetSetFileTimestamp(inf_path, &ft_c, &ft_a, &ft_w, 0) == 0);
    CHECK((ft_w.dwLowDateTime | ft_w.dwHighDateTime) != 0);
    ULONGLONG target64 = 133486272000000000ULL;
    FILETIME set_ft;
    set_ft.dwLowDateTime = (DWORD)(target64 & 0xFFFFFFFFULL);
    set_ft.dwHighDateTime = (DWORD)(target64 >> 32);
    CHECK(pGetSetFileTimestamp(inf_path, NULL, &set_ft, &set_ft, 1) == 0);
    FILETIME got_ft = {0};
    CHECK(pGetSetFileTimestamp(inf_path, NULL, NULL, &got_ft, 0) == 0);
    ULONGLONG got64 = ((ULONGLONG)got_ft.dwHighDateTime << 32) | got_ft.dwLowDateTime;
    CHECK(got64 / 10000000ULL == target64 / 10000000ULL);
    DeleteFileW(inf_path);

    puts("PASS setup");
    return 0;
}
