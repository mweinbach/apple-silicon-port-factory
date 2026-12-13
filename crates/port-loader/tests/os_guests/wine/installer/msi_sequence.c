// x64 PE probe of patch applicability, XML inputs and the Win64 SDK layout.
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"
#define _WIN32_MSI 500
#include <msi.h>
#include <stddef.h>

#define BIND(symbol, ...)                                                     \
    UINT(WINAPI *symbol)(__VA_ARGS__) = (void *)GetProcAddress(dll, #symbol); \
    CHECK(symbol != NULL)
#define SLOT(ordinal, symbol) CHECK((void *)symbol == (void *)GetProcAddress(dll, MAKEINTRESOURCEA(ordinal)))
#define PRODUCT "{A03B7DF5-428F-45D2-B987-191B79F0E54F}"
#define UPGRADE "{3F93F2C1-31CB-4E88-9B93-AE7F687AFB0E}"
#define FIX_A "{9ACF21D8-65F1-4730-9F93-E645BD777942}"
#define FIX_B "{A3A84E23-5F5A-4B65-8600-1DCD09E82591}"
#define FIX_C "{6E67CA32-7F51-4B38-84CE-B228E34A537B}"
#define PATCH(id, target, seq, attr)                                                      \
    "<MsiPatch xmlns=\"http://www.microsoft.com/msi/patch_applicability.xsd\" "           \
    "SchemaVersion=\"1.0.0.0\" MinMsiVersion=\"1\" PatchGUID=\"" id "\">"                 \
    "<TargetProduct><TargetProductCode Validate=\"true\">" PRODUCT "</TargetProductCode>" \
    "<TargetVersion Validate=\"true\" ComparisonType=\"Equal\" "                          \
    "ComparisonFilter=\"MajorMinorUpdate\">" target "</TargetVersion>"                    \
    "<TargetLanguage Validate=\"true\">1033</TargetLanguage>"                             \
    "<UpgradeCode Validate=\"true\">" UPGRADE "</UpgradeCode></TargetProduct>"            \
    "<TargetProductCode>" PRODUCT "</TargetProductCode>"                                  \
    "<SequenceData><PatchFamily>Fixes</PatchFamily><Sequence>" seq "</Sequence>"          \
    "<Attributes>" attr "</Attributes></SequenceData></MsiPatch>"

_Static_assert(sizeof(MSIPATCHSEQUENCEINFOA) == 24, "A size");
_Static_assert(sizeof(MSIPATCHSEQUENCEINFOW) == 24, "W size");
_Static_assert(offsetof(MSIPATCHSEQUENCEINFOW, dwOrder) == 12, "order");
_Static_assert(offsetof(MSIPATCHSEQUENCEINFOW, uStatus) == 16, "status");

static int store(const char *path, const char *text) {
    DWORD len = (DWORD)strlen(text), wrote = 0;
    HANDLE file = CreateFileA(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, 0, NULL);
    CHECK(file != INVALID_HANDLE_VALUE);
    CHECK(WriteFile(file, text, len, &wrote, NULL) && wrote == len);
    CHECK(CloseHandle(file));
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE dll = LoadLibraryW(L"msi.dll");
    CHECK(dll);
    BIND(MsiOpenDatabaseA, LPCSTR, LPCSTR, UINT *);
    BIND(MsiDatabaseImportA, UINT, LPCSTR, LPCSTR);
    BIND(MsiDatabaseCommit, UINT);
    BIND(MsiCloseHandle, UINT);
    BIND(MsiExtractPatchXMLDataA, LPCSTR, DWORD, LPSTR, DWORD *);
    BIND(MsiExtractPatchXMLDataW, LPCWSTR, DWORD, LPWSTR, DWORD *);
    BIND(MsiDeterminePatchSequenceA, LPCSTR, LPCSTR, MSIINSTALLCONTEXT, DWORD, MSIPATCHSEQUENCEINFOA *);
    BIND(MsiDeterminePatchSequenceW, LPCWSTR, LPCWSTR, MSIINSTALLCONTEXT, DWORD, MSIPATCHSEQUENCEINFOW *);
    BIND(MsiDetermineApplicablePatchesA, LPCSTR, DWORD, MSIPATCHSEQUENCEINFOA *);
    BIND(MsiDetermineApplicablePatchesW, LPCWSTR, DWORD, MSIPATCHSEQUENCEINFOW *);
    SLOT(241, MsiExtractPatchXMLDataA);
    SLOT(242, MsiExtractPatchXMLDataW);
    SLOT(253, MsiDeterminePatchSequenceA);
    SLOT(254, MsiDeterminePatchSequenceW);
    SLOT(277, MsiDetermineApplicablePatchesA);
    SLOT(278, MsiDetermineApplicablePatchesW);

    char root[MAX_PATH], dir[MAX_PATH], db[MAX_PATH], idt[MAX_PATH], xml[MAX_PATH];
    DWORD n = GetTempPathA(MAX_PATH, root);
    CHECK(n && n < MAX_PATH - 70);
    snprintf(dir, sizeof(dir), "%spfs-%lu-%lu", root, GetCurrentProcessId(), GetTickCount());
    CHECK(CreateDirectoryA(dir, NULL));
    snprintf(db, sizeof(db), "%s\\base.msi", dir);
    snprintf(idt, sizeof(idt), "%s\\base.idt", dir);
    snprintf(xml, sizeof(xml), "%s\\early.xml", dir);
    CHECK(!store(idt, "Property\tValue\r\ns72\tl0\r\nProperty\tProperty\r\n"
                      "ProductCode\t" PRODUCT "\r\nProductLanguage\t1033\r\n"
                      "ProductVersion\t1.2.3\r\nUpgradeCode\t" UPGRADE "\r\n"));
    CHECK(!store(xml, PATCH(FIX_A, "1.2.3", "1.0.2", "0")));
    UINT handle = 0;
    CHECK(!MsiOpenDatabaseA(db, (LPCSTR)(uintptr_t)3, &handle) && handle);
    CHECK(!MsiDatabaseImportA(handle, dir, "base.idt"));
    CHECK(!MsiDatabaseCommit(handle) && !MsiCloseHandle(handle));

    MSIPATCHSEQUENCEINFOA a[3] = {
        {PATCH(FIX_B, "1.2.3", "1.0.10", "0"), MSIPATCH_DATATYPE_XMLBLOB, 99, 99},
        {xml, MSIPATCH_DATATYPE_XMLPATH, 99, 99},
        {PATCH(FIX_C, "1.2.4", "1.0.11", "0"), MSIPATCH_DATATYPE_XMLBLOB, 99, 99},
    };
    unsigned char odd[2 + sizeof(a)];
    memset(odd, 0xcc, sizeof(odd));
    memcpy(odd + 1, a, sizeof(a));
    CHECK(!MsiDetermineApplicablePatchesA(db, 3, (MSIPATCHSEQUENCEINFOA *)(odd + 1)));
    memcpy(a, odd + 1, sizeof(a));
    CHECK(odd[0] == 0xcc && odd[sizeof(odd) - 1] == 0xcc);
    CHECK(a[0].dwOrder == 1 && a[0].uStatus == ERROR_SUCCESS);
    CHECK(a[1].dwOrder == 0 && a[1].uStatus == ERROR_SUCCESS);
    CHECK(a[1].szPatchData == xml && a[1].ePatchDataType == MSIPATCH_DATATYPE_XMLPATH);
    CHECK(a[2].dwOrder == (DWORD)-1 && a[2].uStatus == ERROR_PATCH_TARGET_NOT_FOUND);
    a[0].szPatchData = PATCH(FIX_B, "1.2.3", "1.0.10", "1");
    CHECK(!MsiDetermineApplicablePatchesA(db, 2, a));
    CHECK(!a[0].dwOrder && !a[0].uStatus);
    CHECK(a[1].dwOrder == (DWORD)-1 && !a[1].uStatus);

    WCHAR wdb[MAX_PATH], wxml[MAX_PATH];
    CHECK(MultiByteToWideChar(CP_ACP, 0, db, -1, wdb, MAX_PATH));
    CHECK(MultiByteToWideChar(CP_ACP, 0, xml, -1, wxml, MAX_PATH));
    MSIPATCHSEQUENCEINFOW w = {wxml, MSIPATCH_DATATYPE_XMLPATH, 99, 99};
    CHECK(!MsiDetermineApplicablePatchesW(wdb, 1, &w));
    CHECK(!w.uStatus && !w.dwOrder);
    w.ePatchDataType = MSIPATCH_DATATYPE_XMLBLOB;
    w.szPatchData = L"<MsiPatch/>";
    CHECK(MsiDetermineApplicablePatchesW(wdb, 1, &w) == ERROR_INVALID_PATCH_XML);
    CHECK(w.dwOrder == (DWORD)-1 && w.uStatus == ERROR_INVALID_PATCH_XML);

    CHECK(MsiDeterminePatchSequenceA(PRODUCT, NULL, MSIINSTALLCONTEXT_ALL, 2, a) == ERROR_INVALID_PARAMETER);
    CHECK(a[0].dwOrder == (DWORD)-1 && a[1].dwOrder == (DWORD)-1);
    CHECK(MsiDeterminePatchSequenceW(L"{A03B7DF5-428F-45D2-B987-191B79F0E54F}", L"S-1-1-0",
                                     MSIINSTALLCONTEXT_MACHINE, 1, &w) == ERROR_INVALID_PARAMETER);
    n = 0xabcdefu;
    CHECK(MsiExtractPatchXMLDataA(db, 0, NULL, &n) == ERROR_PATCH_PACKAGE_INVALID);
    CHECK(MsiExtractPatchXMLDataW(wdb, 1, NULL, &n) == ERROR_INVALID_PARAMETER);
    CHECK(n == 0xabcdefu);
    CHECK(DeleteFileA(xml) && DeleteFileA(idt) && DeleteFileA(db));
    CHECK(RemoveDirectoryA(dir) && FreeLibrary(dll));
    puts("PASS msi_sequence");
    return 0;
}
