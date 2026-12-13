// MakeCat-style definition, errors, enumeration and unsigned CTL readback.
#undef _WIN32_WINNT
#include "check.h"
#include <wincrypt.h>
#include <wintrust.h>
#include <mssip.h>
#include <mscat.h>

_Static_assert(sizeof(CRYPTCATCDF) == 48, "Win64 CRYPTCATCDF");
typedef CRYPTCATMEMBER *(WINAPI *Next)(CRYPTCATCDF *, CRYPTCATMEMBER *, PFN_CDF_PARSE_ERROR_CALLBACK);
typedef LPWSTR (WINAPI *NextTag)(CRYPTCATCDF *, LPWSTR, PFN_CDF_PARSE_ERROR_CALLBACK, CRYPTCATMEMBER **, BOOL);
typedef CRYPTCATATTRIBUTE *(WINAPI *NextAttr)(CRYPTCATCDF *, CRYPTCATMEMBER *, CRYPTCATATTRIBUTE *, PFN_CDF_PARSE_ERROR_CALLBACK);
typedef CRYPTCATATTRIBUTE *(WINAPI *TaggedAttr)(CRYPTCATCDF *, LPWSTR, CRYPTCATMEMBER *, CRYPTCATATTRIBUTE *, PFN_CDF_PARSE_ERROR_CALLBACK);

static DWORD errors, area, code;
static void WINAPI report(DWORD a, DWORD c, WCHAR *line) {
    if (line && line[0]) errors++;
    area = a;
    code = c;
}

static int write_bytes(WCHAR *name, const void *data, DWORD count) {
    HANDLE file = CreateFileW(name, GENERIC_WRITE, 0, NULL, TRUNCATE_EXISTING, 0, NULL);
    DWORD n = 0;
    CHECK(file != INVALID_HANDLE_VALUE);
    CHECK(WriteFile(file, data, count, &n, NULL) && n == count);
    CHECK(CloseHandle(file));
    return 0;
}

#define ENTRY(variable,lib,name) __typeof__(&name) variable = (void *)GetProcAddress(lib,#name); CHECK(variable)
static int exercise(WCHAR *def, WCHAR *sample, WCHAR *out) {
    HMODULE m = LoadLibraryA("mscat32.dll"), w = LoadLibraryA("wintrust.dll");
    CHECK(m && w);
    ENTRY(openDef, m, CryptCATCDFOpen);
    ENTRY(closeDef, w, CryptCATCDFClose);
    ENTRY(first, w, CryptCATCDFEnumMembersByCDFTagEx);
    ENTRY(attr, m, CryptCATCDFEnumCatAttributes);
    ENTRY(openCat, m, CryptCATOpen);
    ENTRY(closeCat, w, CryptCATClose);
    ENTRY(nextMember, w, CryptCATEnumerateMember);
    ENTRY(getAttr, m, CryptCATGetAttrInfo);
    ENTRY(getCatAttr, w, CryptCATGetCatAttrInfo);
    Next next = (Next)GetProcAddress(w, "CryptCATCDFEnumMembers");
    NextTag nextTag = (NextTag)GetProcAddress(m, "CryptCATCDFEnumMembersByCDFTag");
    NextAttr nextAttr = (NextAttr)GetProcAddress(w, "CryptCATCDFEnumAttributes");
    TaggedAttr taggedAttr = (TaggedAttr)GetProcAddress(m, "CryptCATCDFEnumAttributesWithCDFTag");
    CHECK(next && nextTag && nextAttr && taggedAttr);

    CHECK(!openDef(def, report) && !GetLastError());
    CHECK(errors == 1 && !area && code == CRYPTCAT_E_CDF_TAGNOTFOUND);
    CHECK(!write_bytes(sample, "abc", 3));
    WCHAR text[1024] = L"\xfeff[CatalogHeader]\r\nName=";
    wcscat(text, wcsrchr(out, L'\\') + 1);
    wcscat(text, L"\r\nResultDir=.\\\r\nPublicVersion=1\r\nCatalogVersion=2\r\nHashAlgorithms=SHA256\r\n"
                  L"CATATTR1=0x10010001:owner:test\r\nCATATTR2=0x10010001:broken\r\n"
                  L"[CatalogFiles]\r\nmissing=");
    wcscat(text, wcsrchr(out, L'\\') + 1);
    wcscat(text, L"\r\n<HASH>sample=.\\");
    wcscat(text, wcsrchr(sample, L'\\') + 1);
    wcscat(text, L"\r\n<HASH>sampleATTR1=0x10020001:kind:AAEC\r\n");
    CHECK(!write_bytes(def, text, (DWORD)(2 * wcslen(text))));

    CRYPTCATCDF *cdf = openDef(def, report);
    CHECK(cdf && cdf->cbStruct == sizeof(*cdf) && cdf->hCATStore && cdf->hFile);
    CHECK(!closeDef(NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(closeDef(cdf));
    CHECK(!closeDef(cdf));
    HANDLE catalog = openCat(out, CRYPTCAT_OPEN_EXISTING, 0, 0, 0);
    CHECK(catalog && catalog != INVALID_HANDLE_VALUE);
    CHECK(!nextMember(catalog, NULL) && !getCatAttr(catalog, L"owner"));
    CHECK(closeCat(catalog) && DeleteFileW(out));

    cdf = openDef(def, report);
    CHECK(cdf && !GetLastError());
    CRYPTCATATTRIBUTE *a = attr(cdf, NULL, report);
    CHECK(a && !wcscmp(a->pwszReferenceTag, L"owner"));
    CHECK(a->cbValue == sizeof(L"test") && !memcmp(a->pbValue, L"test", sizeof(L"test")));
    CHECK(!attr(cdf, a, report));
    CHECK(errors == 2 && area == 0x20000 && code == CRYPTCAT_E_CDF_ATTR_TOOFEWVALUES);
    CRYPTCATMEMBER *member = (void *)0x1234;
    CHECK(!first(cdf, NULL, report, &member, TRUE, (void *)1));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER && member == (void *)0x1234);
    CHECK(!next(cdf, NULL, report));
    CHECK(errors == 3 && area == 0x10000 && code == CRYPTCAT_E_CDF_MEMBER_FILENOTFOUND);
    WCHAR *key = first(cdf, NULL, report, &member, TRUE, NULL);
    CHECK(key && !wcscmp(key, L"<HASH>sample") && member && member != (void *)0x1234);
    CHECK(cdf->dwCurFilePos > cdf->dwLastMemberOffset && cdf->dwLastMemberOffset && !cdf->fEOF);
    CHECK(!wcscmp(member->pwszReferenceTag, L"BA7816BF8F01CFEA414140DE5DAE2223B00361A396177A9CB410FF61F20015AD"));
    CHECK(!taggedAttr(cdf, L"other", member, NULL, NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    CRYPTCATATTRIBUTE *b = taggedAttr(cdf, key, member, NULL, report);
    CHECK(b && nextAttr(cdf, member, NULL, report) == b);
    CHECK(!nextAttr(cdf, member, a, NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!nextTag(cdf, key, NULL, &member, FALSE) && cdf->fEOF);
    CHECK(closeDef(cdf));
    catalog = openCat(out, CRYPTCAT_OPEN_EXISTING, 0, 0, 0);
    CHECK(catalog && catalog != INVALID_HANDLE_VALUE);
    member = nextMember(catalog, NULL);
    CHECK(member && member->pIndirectData && member->pIndirectData->Digest.cbData == 32);
    CHECK(getCatAttr(catalog, L"owner"));
    b = getAttr(catalog, member, L"kind");
    CHECK(b && b->cbValue == 3 && !memcmp(b->pbValue, "\x00\x01\x02", 3));
    CHECK(!nextMember(catalog, member));
    CHECK(closeCat(catalog));
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    WCHAR dir[MAX_PATH], def[MAX_PATH], sample[MAX_PATH], out[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, dir);
    CHECK(n && n < MAX_PATH - 24);
    CHECK(GetTempFileNameW(dir, L"cdf", 0, def));
    CHECK(GetTempFileNameW(dir, L"src", 0, sample));
    wcscpy(out, def);
    wcscat(out, L".cat");
    CHECK(GetFileAttributesW(out) == INVALID_FILE_ATTRIBUTES);
    int result = exercise(def, sample, out);
    DeleteFileW(out);
    CHECK(DeleteFileW(def) && DeleteFileW(sample));
    CHECK(!result);
    puts("PASS trust_cdf");
    return 0;
}
