// Exercise the same store through WinTrust and its legacy MSCAT32 forwarders.
// The test creates an unsigned metadata catalog in the guest's temporary root.
#undef _WIN32_WINNT
#include "check.h"
#include <wincrypt.h>
#include <wintrust.h>
#include <mssip.h>
#include <mscat.h>

typedef struct {
    DWORD cbStruct, version;
    WCHAR *filename;
    HCRYPTPROV provider;
    DWORD encoding, flags;
    HANDLE reserved, attributes, message, sorted;
} Store;

_Static_assert(sizeof(Store) == 64, "Win64 CRYPTCATSTORE");
typedef Store *(WINAPI *StoreFrom)(HANDLE);
typedef HANDLE (WINAPI *HandleFrom)(Store *);

#define ENTRY(variable,lib,name) __typeof__(&name) variable = (void *)GetProcAddress(lib,#name); CHECK(variable)

static int exercise(WCHAR *path) {
    HMODULE m = LoadLibraryA("mscat32.dll"), w = LoadLibraryA("wintrust.dll");
    CHECK(m && w);
    ENTRY(openCat, m, CryptCATOpen);
    ENTRY(closeCat, w, CryptCATClose);
    ENTRY(putMember, m, CryptCATPutMemberInfo);
    ENTRY(putAttr, m, CryptCATPutAttrInfo);
    ENTRY(putCatalogAttr, w, CryptCATPutCatAttrInfo);
    ENTRY(persist, m, CryptCATPersistStore);
    ENTRY(getMember, w, CryptCATGetMemberInfo);
    ENTRY(getAttr, w, CryptCATGetAttrInfo);
    ENTRY(getCatalogAttr, m, CryptCATGetCatAttrInfo);
    ENTRY(acquire, m, CryptCATAdminAcquireContext);
    ENTRY(release, w, CryptCATAdminReleaseContext);
    ENTRY(add, m, CryptCATAdminAddCatalog);
    ENTRY(remove, w, CryptCATAdminRemoveCatalog);
    ENTRY(info, w, CryptCATCatalogInfoFromContext);
    ENTRY(releaseInfo, m, CryptCATAdminReleaseCatalogContext);
    ENTRY(find, w, CryptCATAdminEnumCatalogFromHash);
    StoreFrom storeFrom = (StoreFrom)GetProcAddress(w, "CryptCATStoreFromHandle");
    HandleFrom handleFrom = (HandleFrom)GetProcAddress(m, "CryptCATHandleFromStore");
    CHECK(storeFrom && handleFrom);

    GUID subsystem = {0x6d357cee,0x84e3,0x4643,{0xa7,0x37,0x9f,0xc2,0x91,0xba,0xbb,0x7b}};
    subsystem.Data1 ^= GetCurrentProcessId();
    HCATADMIN admin = NULL;
    CHECK(acquire(&admin, &subsystem, 0));
    CHECK(!add(admin, path, NULL, 0) && GetLastError() == ERROR_BAD_FORMAT);
    HANDLE cat = openCat(path, CRYPTCAT_OPEN_ALWAYS, 0, CRYPTCAT_VERSION_1, 0);
    CHECK(cat && cat != INVALID_HANDLE_VALUE);
    Store *store = storeFrom(cat);
    CHECK(store && store->cbStruct == sizeof(Store) && store->version == CRYPTCAT_VERSION_1);
    CHECK(store->encoding == (PKCS_7_ASN_ENCODING | X509_ASN_ENCODING));
    CHECK(handleFrom(store) == cat && store->filename);
    CHECK(handleFrom((Store *)((BYTE *)store + 1)) == INVALID_HANDLE_VALUE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    SIP_INDIRECT_DATA indirect = {0};
    BYTE hash[20], metadata[] = {0x30,0};
    GUID subject = {0xde351a42,0x8e59,0x11d0,{0x8c,0x47,0,0xc0,0x4f,0xc2,0x95,0xee}};
    for (unsigned i = 0; i < sizeof(hash); i++) hash[i] = 3 * i + 1;
    indirect.Data.pszObjId = "1.3.6.1.4.1.311.2.1.25";
    indirect.Data.Value.cbData = sizeof(metadata);
    indirect.Data.Value.pbData = metadata;
    indirect.DigestAlgorithm.pszObjId = szOID_OIWSEC_sha1;
    indirect.Digest.cbData = sizeof(hash);
    indirect.Digest.pbData = hash;
    CRYPTCATMEMBER *member = putMember(cat, NULL, L"sample", &subject, 0x200, sizeof(indirect), (BYTE *)&indirect);
    CHECK(member && getMember(cat, L"SAMPLE") == member && member->pIndirectData);
    CHECK(!putMember(cat, NULL, L"sample", &subject, 0x200, sizeof(indirect), (BYTE *)&indirect));
    CHECK(GetLastError() == (DWORD)CRYPT_E_EXISTS);
    DWORD flags = CRYPTCAT_ATTR_AUTHENTICATED | CRYPTCAT_ATTR_NAMEASCII | CRYPTCAT_ATTR_DATAASCII;
    BYTE a[] = {'a', 'b', 0}, b[] = {'c', 'd', 'e', 0};
    CHECK(putAttr(cat, member, L"label", flags, sizeof(a), a));
    CHECK(!putAttr(cat, member, L"label", flags, sizeof(b), b));
    CRYPTCATATTRIBUTE *attr = putAttr(cat, member, L"label", flags | CRYPTCAT_ATTR_DATAREPLACE, sizeof(b), b);
    CHECK(attr && getAttr(cat, member, L"label") == attr);
    CHECK(putCatalogAttr(cat, L"category", flags, sizeof(a), a));
    CHECK(persist(cat));
    CHECK(closeCat(cat));
    CHECK(!storeFrom(cat) && !persist(cat));
    cat = openCat(path, CRYPTCAT_OPEN_EXISTING, 0, 0, 0);
    CHECK(cat && cat != INVALID_HANDLE_VALUE);
    member = getMember(cat, L"sample");
    CHECK(member && member->pIndirectData->Digest.cbData == sizeof(hash));
    CHECK(!memcmp(member->pIndirectData->Digest.pbData, hash, sizeof(hash)));
    attr = getAttr(cat, member, L"label");
    CHECK(attr && attr->cbValue == sizeof(b) && !memcmp(attr->pbValue,b,sizeof(b)));
    attr = getCatalogAttr(cat, L"category");
    CHECK(attr && attr->cbValue == sizeof(a) && !memcmp(attr->pbValue,a,sizeof(a)));
    CHECK(closeCat(cat));

    CHECK(!add(admin, path, L"..\\bad.cat", 0) && GetLastError() == ERROR_INVALID_NAME);
    HCATINFO item = add(admin, path, NULL, 0);
    CHECK(item);
    CATALOG_INFO ci = {0};
    ci.cbStruct = sizeof(ci);
    CHECK(info(item, &ci, 0));
    CHECK(releaseInfo(admin, item, 0));
    CHECK(remove(admin, ci.wszCatalogFile, 0));
    CHECK(GetFileAttributesW(ci.wszCatalogFile) != INVALID_FILE_ATTRIBUTES);
    HCATINFO found = find(admin, hash, sizeof(hash), 0, NULL);
    CHECK(found && releaseInfo(admin, found, 0));
    WCHAR *slash = wcsrchr(ci.wszCatalogFile, L'\\');
    CHECK(slash && slash[1] && remove(admin, slash + 1, 0));
    CHECK(GetFileAttributesW(ci.wszCatalogFile) == INVALID_FILE_ATTRIBUTES);
    CHECK(release(admin, 0));
    *slash = 0;
    RemoveDirectoryW(ci.wszCatalogFile);
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    WCHAR temp[MAX_PATH], path[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, temp);
    CHECK(n && n < MAX_PATH && GetTempFileNameW(temp, L"cat", 0, path));
    int result = exercise(path);
    CHECK(DeleteFileW(path));
    CHECK(!result);
    puts("PASS trust_catalog");
    return 0;
}
