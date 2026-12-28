// x64 MSI session queries. All handles use an in-memory database and no files are installed.
#undef _WIN32_WINNT
#include "check.h"
#define _WIN32_MSI 500
#include <msiquery.h>

#define BIND(name)                                                  \
    __typeof__(&name) p##name = (void *)GetProcAddress(msi, #name); \
    CHECK(p##name)
#define ORD(name, num) CHECK((void *)p##name == (void *)GetProcAddress(msi, MAKEINTRESOURCEA(num)))
#define API(name, num) \
    BIND(name);        \
    ORD(name, num)

static struct {
    MSIHANDLE handle;
    unsigned calls, failures;
    __typeof__(&MsiGetFeatureStateA) state;
} observer;

static int WINAPI launch_error(LPVOID context, UINT type, LPCSTR message) {
    ++observer.calls;
    INSTALLSTATE installed = INSTALLSTATE_INVALIDARG, action = INSTALLSTATE_INVALIDARG;
    // Calling into the same package from its callback must be safe.
    if (context != &observer || type != INSTALLMESSAGE_ERROR || !message ||
        strcmp(message, "Select Core for Q:\\GuestCost\\") ||
        observer.state(observer.handle, "Core", &installed, &action) != ERROR_SUCCESS ||
        installed != INSTALLSTATE_ABSENT || action != INSTALLSTATE_UNKNOWN)
        ++observer.failures;
    return IDOK;
}

int main(void) {
    HMODULE msi = LoadLibraryW(L"msi.dll");
    CHECK(msi);
    BIND(MsiOpenDatabaseA);
    BIND(MsiDatabaseOpenViewA);
    BIND(MsiViewExecute);
    BIND(MsiCloseHandle);
    BIND(MsiOpenPackageA);
    BIND(MsiSetPropertyW);
    BIND(MsiEvaluateConditionW);
    BIND(MsiSetExternalUIA);
    BIND(MsiCreateRecord);
    BIND(MsiRecordSetStringA);
    BIND(MsiFormatRecordW);
    API(MsiDoActionA, 33);
    API(MsiDoActionW, 34);
    API(MsiGetComponentStateA, 50);
    API(MsiGetComponentStateW, 51);
    API(MsiGetFeatureCostA, 53);
    API(MsiGetFeatureCostW, 54);
    API(MsiGetFeatureStateA, 57);
    API(MsiGetFeatureStateW, 58);
    API(MsiGetFeatureValidStatesA, 61);
    API(MsiGetFeatureValidStatesW, 62);
    API(MsiSetComponentStateA, 134);
    API(MsiSetComponentStateW, 135);
    API(MsiSetFeatureStateA, 138);
    API(MsiSetFeatureStateW, 139);
    API(MsiSetInstallLevel, 140);
    API(MsiVerifyDiskSpace, 142);
    API(MsiEnumComponentCostsA, 220);
    API(MsiEnumComponentCostsW, 221);

    MSIHANDLE db = 0, h = 0;
    CHECK(pMsiOpenDatabaseA("", MSIDBOPEN_CREATE, &db) == ERROR_SUCCESS && db);
    const char *sql[] = {
        "CREATE TABLE `Directory` (`Directory` CHAR(72) NOT NULL, `Directory_Parent` CHAR(72), `DefaultDir` "
        "CHAR(255) NOT NULL PRIMARY KEY `Directory`)",
        "INSERT INTO `Directory` (`Directory`,`DefaultDir`) VALUES ('TARGETDIR','SourceDir')",
        "CREATE TABLE `Feature` (`Feature` CHAR(38) NOT NULL, `Level` SHORT NOT NULL, `Attributes` SHORT NOT "
        "NULL PRIMARY KEY `Feature`)",
        "INSERT INTO `Feature` (`Feature`,`Level`,`Attributes`) VALUES ('Core',2,0)",
        "CREATE TABLE `Component` (`Component` CHAR(72) NOT NULL, `Directory_` CHAR(72) NOT NULL, "
        "`Attributes` SHORT NOT NULL, `KeyPath` CHAR(72) PRIMARY KEY `Component`)",
        "INSERT INTO `Component` (`Component`,`Directory_`,`Attributes`,`KeyPath`) VALUES "
        "('Main','TARGETDIR',0,'One')",
        "CREATE TABLE `FeatureComponents` (`Feature_` CHAR(38) NOT NULL, `Component_` CHAR(72) NOT NULL "
        "PRIMARY KEY `Feature_`,`Component_`)",
        "INSERT INTO `FeatureComponents` (`Feature_`,`Component_`) VALUES ('Core','Main')",
        "CREATE TABLE `File` (`File` CHAR(72) NOT NULL, `Component_` CHAR(72) NOT NULL, `FileName` CHAR(255) "
        "NOT NULL, `FileSize` LONG NOT NULL PRIMARY KEY `File`)",
        "INSERT INTO `File` (`File`,`Component_`,`FileName`,`FileSize`) VALUES "
        "('One','Main','guest_test.txt',4097)",
        "CREATE TABLE `LaunchCondition` (`Condition` CHAR(255) NOT NULL, `Description` CHAR(255) NOT NULL "
        "PRIMARY KEY `Condition`)",
        "INSERT INTO `LaunchCondition` (`Condition`,`Description`) VALUES ('&Core = 3 AND $Main = 3','Select "
        "Core for [TARGETDIR]')",
    };
    for (unsigned i = 0; i < sizeof(sql) / sizeof(sql[0]); ++i) {
        MSIHANDLE v = 0;
        CHECK(pMsiDatabaseOpenViewA(db, sql[i], &v) == ERROR_SUCCESS && v);
        CHECK(pMsiViewExecute(v, 0) == ERROR_SUCCESS);
        CHECK(pMsiCloseHandle(v) == ERROR_SUCCESS);
    }
    char pkg[32];
    snprintf(pkg, sizeof(pkg), "#%u", (unsigned)db);
    CHECK(pMsiOpenPackageA(pkg, &h) == ERROR_SUCCESS && h);
    CHECK(pMsiCloseHandle(db) == ERROR_SUCCESS);
    CHECK(pMsiSetPropertyW(h, L"TARGETDIR", L"Q:\\GuestCost\\") == ERROR_SUCCESS);
    INSTALLSTATE installed = INSTALLSTATE_INVALIDARG, action = INSTALLSTATE_INVALIDARG;
    CHECK(pMsiGetFeatureStateA(h, "Core", &installed, &action) == ERROR_UNKNOWN_FEATURE);
    CHECK(installed == INSTALLSTATE_INVALIDARG && action == INSTALLSTATE_INVALIDARG);
    CHECK(pMsiVerifyDiskSpace(0) == ERROR_INVALID_HANDLE);
    CHECK(pMsiVerifyDiskSpace(h) == ERROR_INVALID_HANDLE_STATE);
    CHECK(pMsiDoActionA(h, "CostInitialize") == ERROR_SUCCESS);
    CHECK(pMsiGetComponentStateW(h, L"Main", &installed, &action) == ERROR_SUCCESS);
    CHECK(installed == INSTALLSTATE_UNKNOWN && action == INSTALLSTATE_UNKNOWN);
    CHECK(pMsiDoActionW(h, L"FileCost") == ERROR_SUCCESS);
    CHECK(pMsiDoActionW(h, L"CostFinalize") == ERROR_SUCCESS);
    CHECK(pMsiGetFeatureStateW(h, L"Core", &installed, &action) == ERROR_SUCCESS);
    CHECK(installed == INSTALLSTATE_ABSENT && action == INSTALLSTATE_UNKNOWN);
    CHECK(pMsiVerifyDiskSpace(h) == ERROR_SUCCESS);
    CHECK(pMsiDoActionA(h, "ResolveSource") == ERROR_INSTALL_SOURCE_ABSENT);
    observer.handle = h;
    observer.state = pMsiGetFeatureStateA;
    CHECK(!pMsiSetExternalUIA(launch_error, INSTALLLOGMODE_ERROR, &observer));
    CHECK(pMsiDoActionW(h, L"LaunchConditions") == ERROR_INSTALL_FAILURE);
    CHECK(observer.calls == 1 && !observer.failures);
    CHECK(pMsiSetInstallLevel(h, 2) == ERROR_SUCCESS);
    CHECK(pMsiDoActionA(h, "LaunchConditions") == ERROR_SUCCESS);
    CHECK(observer.calls == 1 && !observer.failures);
    CHECK(pMsiSetExternalUIA(NULL, 0, NULL) == launch_error);
    MSIHANDLE record = pMsiCreateRecord(0);
    CHECK(record);
    CHECK(pMsiRecordSetStringA(record, 0, "[#One]|[$Main]") == ERROR_SUCCESS);
    WCHAR result[80] = {0};
    DWORD units = 80;
    CHECK(pMsiFormatRecordW(h, record, result, &units) == ERROR_SUCCESS);
    CHECK(!wcscmp(result, L"Q:\\GuestCost\\guest_test.txt|Q:\\GuestCost\\") && units == wcslen(result));
    CHECK(pMsiCloseHandle(record) == ERROR_SUCCESS);
    CHECK(pMsiEvaluateConditionW(h, L"&Core = 3 AND $Main = 3") == MSICONDITION_TRUE);
    DWORD valid = 0;
    CHECK(pMsiGetFeatureValidStatesA(h, "Core", &valid) == ERROR_SUCCESS && valid == 14);
    valid = 0;
    CHECK(pMsiGetFeatureValidStatesW(h, L"Core", &valid) == ERROR_SUCCESS && valid == 14);
    int cost = 0, temp = -1;
    CHECK(pMsiGetFeatureCostW(h, L"Core", MSICOSTTREE_SELFONLY, INSTALLSTATE_LOCAL, &cost) == ERROR_SUCCESS);
    CHECK(cost == 16);
    BYTE drive[8];
    memset(drive, 0x5a, sizeof(drive));
    DWORD len = 2;
    CHECK(pMsiEnumComponentCostsW(h, L"Main", 0, INSTALLSTATE_LOCAL, (WCHAR *)(drive + 1), &len, &cost,
                                  &temp) == ERROR_MORE_DATA);
    CHECK(len == 2 && drive[5] == 0x5a);
    len = 3;
    CHECK(pMsiEnumComponentCostsW(h, L"Main", 0, INSTALLSTATE_LOCAL, (WCHAR *)(drive + 1), &len, &cost,
                                  &temp) == ERROR_SUCCESS);
    CHECK(len == 2 && cost == 16 && temp == 0 && !memcmp(drive + 1, L"Q:", 6));
    CHECK(drive[0] == 0x5a && drive[7] == 0x5a);
    len = 3;
    CHECK(pMsiEnumComponentCostsA(h, "Main", 1, INSTALLSTATE_LOCAL, (char *)drive, &len, &cost, &temp) ==
          ERROR_NO_MORE_ITEMS);
    len = 3;
    CHECK(pMsiEnumComponentCostsA(h, "Main", 0, INSTALLSTATE_LOCAL, (char *)drive, &len, &cost, &temp) ==
          ERROR_SUCCESS);
    CHECK(len == 2 && cost == 16 && temp == 0 && !memcmp(drive, "Q:", 3));
    CHECK(pMsiSetFeatureStateW(h, L"Core", INSTALLSTATE_ABSENT) == ERROR_SUCCESS);
    CHECK(pMsiGetFeatureStateA(h, "Core", &installed, &action) == ERROR_SUCCESS &&
          action == INSTALLSTATE_ABSENT);
    CHECK(pMsiSetComponentStateA(h, "Main", INSTALLSTATE_SOURCE) == ERROR_SUCCESS);
    CHECK(pMsiGetComponentStateA(h, "Main", &installed, &action) == ERROR_SUCCESS &&
          action == INSTALLSTATE_SOURCE);
    CHECK(pMsiSetComponentStateW(h, L"Main", INSTALLSTATE_LOCAL) == ERROR_SUCCESS);
    CHECK(pMsiGetComponentStateW(h, L"Main", &installed, &action) == ERROR_SUCCESS &&
          action == INSTALLSTATE_LOCAL);
    CHECK(pMsiSetFeatureStateA(h, "Core", INSTALLSTATE_LOCAL) == ERROR_SUCCESS);
    CHECK(pMsiGetFeatureCostA(h, "Core", MSICOSTTREE_SELFONLY, INSTALLSTATE_LOCAL, &cost) == ERROR_SUCCESS &&
          cost == 16);
    CHECK(pMsiCloseHandle(h) == ERROR_SUCCESS);
    CHECK(pMsiSetInstallLevel(h, 1) == ERROR_INVALID_HANDLE);
    CHECK(FreeLibrary(msi));
    puts("msi_feature ok");
    puts("PASS msi_feature");
    return 0;
}
