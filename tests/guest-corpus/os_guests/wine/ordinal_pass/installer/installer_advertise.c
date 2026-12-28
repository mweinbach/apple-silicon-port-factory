// Exercise real CFB generation, assignment, public queries and rollback in a private temp file.
#undef _WIN32_WINNT
#include "check.h"
#define _WIN32_MSI 500
#include <msiquery.h>
#define BIND(name) __typeof__(&name) p##name = (void *)GetProcAddress(msi, #name); CHECK(p##name)
#define SLOT(name,n) BIND(name); CHECK((void *)p##name == (void *)GetProcAddress(msi, MAKEINTRESOURCEA(n)))
#define CODE "{71BFF814-B07F-4DCB-935B-35D7F10CA509}"
static const char *const statements[] = {
    "CREATE TABLE Property (Property CHAR(72) NOT NULL, Value CHAR(0) NOT NULL LOCALIZABLE PRIMARY KEY Property)",
    "INSERT INTO Property VALUES ('ProductCode','" CODE "')",
    "INSERT INTO Property VALUES ('ProductLanguage','1033')",
    "INSERT INTO Property VALUES ('ProductVersion','1.9.17')",
    "INSERT INTO Property VALUES ('ProductName','Guest Only')",
    "CREATE TABLE Feature (Feature CHAR(38) NOT NULL, Level SHORT NOT NULL, Attributes SHORT NOT NULL PRIMARY KEY Feature)",
    "INSERT INTO Feature VALUES ('Tree',1,0)"
};

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE msi = LoadLibraryW(L"msi.dll");
    CHECK(msi);
    SLOT(MsiAdvertiseProductA,5);
    SLOT(MsiAdvertiseProductW,6);
    SLOT(MsiAdvertiseProductExA,227);
    SLOT(MsiAdvertiseProductExW,228);
    SLOT(MsiAdvertiseScriptA,176);
    SLOT(MsiAdvertiseScriptW,177);
    SLOT(MsiProcessAdvertiseScriptA,101);
    SLOT(MsiProcessAdvertiseScriptW,102);
    typedef HRESULT (WINAPI *sig_a)(LPCSTR,DWORD,void **,BYTE *,DWORD *);
    typedef HRESULT (WINAPI *sig_w)(LPCWSTR,DWORD,void **,BYTE *,DWORD *);
    sig_a signa = (void *)GetProcAddress(msi,"MsiGetFileSignatureInformationA");
    sig_w signw = (void *)GetProcAddress(msi,"MsiGetFileSignatureInformationW");
    CHECK(signa && signw);
    CHECK((void *)signa == (void *)GetProcAddress(msi,MAKEINTRESOURCEA(223)));
    CHECK((void *)signw == (void *)GetProcAddress(msi,MAKEINTRESOURCEA(224)));
    BIND(MsiBeginTransactionW);
    BIND(MsiEndTransaction);
    BIND(MsiOpenDatabaseW);
    BIND(MsiDatabaseOpenViewA);
    BIND(MsiDatabaseCommit);
    BIND(MsiViewExecute);
    BIND(MsiCloseHandle);
    BIND(MsiGetSummaryInformationW);
    BIND(MsiSummaryInfoSetPropertyW);
    BIND(MsiSummaryInfoPersist);
    BIND(MsiQueryProductStateA);
    BIND(MsiQueryFeatureStateA);
    BIND(MsiGetProductInfoA);
    HKEY key = (HKEY)(uintptr_t)0x4242;
    CHECK(pMsiAdvertiseProductA(NULL,NULL,NULL,0) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiAdvertiseProductExA("a", (LPCSTR)1, NULL, 0, 0, 1) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiAdvertiseScriptA("a.aas", 2, &key, TRUE) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiAdvertiseScriptW(L"a.aas", 4, &key, FALSE) == ERROR_ACCESS_DENIED);
    CHECK((uintptr_t)key == 0x4242);
    CHECK(pMsiProcessAdvertiseScriptA(NULL,NULL,NULL,FALSE,FALSE) == ERROR_INVALID_PARAMETER);
    CHECK(pMsiProcessAdvertiseScriptW(L"a.aas",NULL,NULL,FALSE,TRUE) == ERROR_ACCESS_DENIED);

    WCHAR dir[MAX_PATH], file[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH,dir);
    CHECK(n && n < MAX_PATH && GetTempFileNameW(dir,L"adv",0,file));
    MSIHANDLE db = 0, summary = 0, tx = 0;
    HANDLE event = NULL;
    CHECK(pMsiOpenDatabaseW(file, (LPCWSTR)3, &db) == 0 && db);
    for (unsigned i = 0; i < sizeof(statements)/sizeof(statements[0]); ++i) {
        MSIHANDLE view = 0;
        CHECK(pMsiDatabaseOpenViewA(db,statements[i],&view) == 0 && view);
        CHECK(pMsiViewExecute(view,0) == 0);
        CHECK(pMsiCloseHandle(view) == 0);
    }
    CHECK(pMsiGetSummaryInformationW(db,NULL,1,&summary) == 0);
    CHECK(pMsiSummaryInfoSetPropertyW(summary,9,30,0,NULL,L"{2B59DD18-CB3F-41C7-A061-E1E51BB1594F}") == 0);
    CHECK(pMsiSummaryInfoPersist(summary) == 0 && pMsiCloseHandle(summary) == 0);
    CHECK(pMsiDatabaseCommit(db) == 0 && pMsiCloseHandle(db) == 0);
    CHECK(pMsiQueryProductStateA(CODE) == INSTALLSTATE_UNKNOWN);
    void *cert = (void *)(uintptr_t)0x2345;
    BYTE hash[4] = {0xcd, 1, 2, 3};
    DWORD size = sizeof(hash);
    CHECK(signa(NULL,0,&cert,hash,&size) == E_INVALIDARG);
    CHECK(signw(file,2,&cert,hash,&size) == E_INVALIDARG);
    CHECK((uintptr_t)cert == 0x2345 && size == sizeof(hash));
    CHECK(signw(file,1,&cert,hash,&size) == (HRESULT)0x800b0100);
    CHECK(!cert && size == sizeof(hash) && hash[0] == 0xcd && hash[3] == 3);
    CHECK(pMsiBeginTransactionW(L"advertise",0,&tx,&event) == 0);
    CHECK(pMsiAdvertiseProductW(file,NULL,L":missing",0) == ERROR_INSTALL_TRANSFORM_FAILURE);
    CHECK(pMsiQueryProductStateA(CODE) == INSTALLSTATE_UNKNOWN);
    CHECK(pMsiAdvertiseProductExW(file,(LPCWSTR)1,NULL,1033,4,0) == 0);
    CHECK(pMsiQueryProductStateA(CODE) == INSTALLSTATE_ADVERTISED);
    CHECK(pMsiQueryFeatureStateA(CODE,"Tree") == INSTALLSTATE_ADVERTISED);
    char value[32] = {0};
    n = sizeof(value);
    CHECK(pMsiGetProductInfoA(CODE,"ProductName",value,&n) == 0 && !strcmp(value,"Guest Only"));
    CHECK(pMsiEndTransaction(0) == 0 && pMsiCloseHandle(tx) == 0 && CloseHandle(event));
    CHECK(pMsiQueryProductStateA(CODE) == INSTALLSTATE_UNKNOWN);
    CHECK(DeleteFileW(file));
    puts("PASS installer_advertise");
    return 0;
}
