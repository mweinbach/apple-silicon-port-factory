// Shared SetupAPI/Configuration Manager exports and process-local state.
#undef _WIN32_WINNT
#include "check.h"
#include <cfgmgr32.h>

#define GET(lib, type, name) type name = (type)(void *)GetProcAddress(lib, #name); CHECK(name)
typedef DWORD (WINAPI *get_flags)(void);
typedef BOOL (WINAPI *admin)(void);
typedef void (WINAPI *set_flags)(DWORD);
typedef BOOL (WINAPI *has_privilege)(LPCWSTR);
typedef BOOL (WINAPI *log_error)(LPCSTR,DWORD);
typedef CONFIGRET (WINAPI *set_class)(LPGUID,ULONG,PCVOID,ULONG,ULONG,HMACHINE);
typedef CONFIGRET (WINAPI *profile)(ULONG,PHWPROFILEINFO_W,ULONG);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE setup = LoadLibraryA("setupapi.dll"), cm = LoadLibraryA("cfgmgr32.dll");
    CHECK(setup && cm);
    GET(setup, get_flags, pSetupGetGlobalFlags);
    GET(setup, set_flags, pSetupSetGlobalFlags);
    GET(setup, has_privilege, DoesUserHavePrivilege);
    GET(setup, log_error, SetupLogErrorA);
    GET(cm, set_class, CM_Set_Class_Registry_PropertyW);
    GET(cm, profile, CM_Get_Hardware_Profile_InfoW);
    set_class setup_set = (set_class)(void *)GetProcAddress(setup, "CM_Set_Class_Registry_PropertyW");
    CHECK(setup_set);
    GET(setup, admin, IsUserAdmin);
    GET(setup, admin, pSetupIsUserAdmin);
    CHECK(!IsUserAdmin() && !pSetupIsUserAdmin());
    DWORD saved = pSetupGetGlobalFlags();
    pSetupSetGlobalFlags(0x89abcdef);
    CHECK(pSetupGetGlobalFlags() == 0x89abcdef);
    pSetupSetGlobalFlags(saved);
    CHECK(DoesUserHavePrivilege(L"SeChangeNotifyPrivilege"));
    CHECK(!DoesUserHavePrivilege(L"NoSuchSetupPrivilege"));
    SetLastError(0xabc);
    CHECK(!SetupLogErrorA("no log", 0) && GetLastError() == ERROR_FILE_INVALID);
    GUID guid = {0};
    DWORD value = 10;
    CHECK(CM_Set_Class_Registry_PropertyW(&guid, CM_CRP_DEVTYPE, &value, 3, 0, NULL) == CR_INVALID_DATA);
    CHECK(CM_Set_Class_Registry_PropertyW(NULL, CM_CRP_DEVTYPE, &value, 4, 0, NULL) == CR_INVALID_POINTER);
    CHECK(setup_set(&guid, CM_CRP_DEVTYPE, &value, 3, 0, NULL) == CR_INVALID_DATA);
    CHECK(setup_set(NULL, CM_CRP_DEVTYPE, &value, 4, 0, NULL) == CR_INVALID_POINTER);
    HWPROFILEINFO_W details;
    memset(&details, 0xcc, sizeof(details));
    CHECK(CM_Get_Hardware_Profile_InfoW(0, &details, 0x4000) == CR_INVALID_FLAG);
    CHECK(details.HWPI_ulHWProfile == 0xcccccccc && details.HWPI_dwFlags == 0xcccccccc);
    puts("PASS setup_support");
    return 0;
}
