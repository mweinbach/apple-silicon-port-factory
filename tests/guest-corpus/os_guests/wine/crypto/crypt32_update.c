// An opaque structural certificate in this guest's own PE. The file is opened
// read-only. Edits affect just the memory cache. No signature checks or writes.
#undef _WIN32_WINNT
#include "check.h"
#include <wincrypt.h>
#define LOAD(name)                                                  \
    __typeof__(&name) p##name = (void *)GetProcAddress(dll, #name); \
    CHECK(p##name)
_Static_assert(sizeof(CERT_CONTEXT) == 40 && sizeof(CRYPT_DATA_BLOB) == 16, "Win64 ABI");
enum { PREFIX = 13, STREAM = 142, DER = 110 };
static const BYTE fixture[] = {
    0x21, 0x72, 0x63, 0x32, 0x21, 0x73, 0x74, 0x6f, 0x72, 0x65, 0x21, 0x40, 0x21, 0x0,  0x0,  0x0,  0x0,
    0x43, 0x45, 0x52, 0x54, 0x20, 0x0,  0x0,  0x0,  0x1,  0x0,  0x0,  0x0,  0x6e, 0x0,  0x0,  0x0,  0x30,
    0x6c, 0x30, 0x5f, 0x2,  0x1,  0x1,  0x30, 0x5,  0x6,  0x3,  0x2a, 0x3,  0x4,  0x30, 0x12, 0x31, 0x10,
    0x30, 0xe,  0x6,  0x3,  0x55, 0x4,  0x3,  0x13, 0x7,  0x46, 0x69, 0x78, 0x74, 0x75, 0x72, 0x65, 0x30,
    0x1e, 0x17, 0xd,  0x32, 0x36, 0x30, 0x31, 0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5a, 0x17,
    0xd,  0x32, 0x37, 0x30, 0x31, 0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5a, 0x30, 0x12, 0x31,
    0x10, 0x30, 0xe,  0x6,  0x3,  0x55, 0x4,  0x3,  0x13, 0x7,  0x46, 0x69, 0x78, 0x74, 0x75, 0x72, 0x65,
    0x30, 0xb,  0x30, 0x5,  0x6,  0x3,  0x2a, 0x3,  0x4,  0x3,  0x2,  0x0,  0xaa, 0x30, 0x5,  0x6,  0x3,
    0x2a, 0x3,  0x4,  0x3,  0x2,  0x0,  0xbb, 0x0,  0x0,  0x0,  0x0,  0x0,  0x0,  0x0,  0x0,  0x0,  0x0,
    0x0,  0x0,  0x3c, 0x74, 0x61, 0x69, 0x6c, 0x3e,
};
int main(void) {
    HMODULE dll = LoadLibraryW(L"crypt32.dll");
    CHECK(dll);
    LOAD(CertOpenStore);
    LOAD(CertCloseStore);
    LOAD(CertControlStore);
    LOAD(CertEnumCertificatesInStore);
    LOAD(CertFreeCertificateContext);
    LOAD(CertDeleteCertificateFromStore);
    LOAD(CertAddEncodedCertificateToStore);
    LOAD(CertAddStoreToCollection);
    LOAD(CertRemoveStoreFromCollection);
    BOOL(WINAPI * update)(HCERTSTORE, HCERTSTORE, DWORD, DWORD) =
        (void *)GetProcAddress(dll, "I_CertUpdateStore");
    CHECK(update);
    HCERTSTORE mem = pCertOpenStore(CERT_STORE_PROV_MEMORY, 0, 0, CERT_STORE_CREATE_NEW_FLAG, NULL);
    HCERTSTORE coll = pCertOpenStore(CERT_STORE_PROV_COLLECTION, 0, 0, 0, NULL);
    CHECK(mem && coll);
    CHECK(pCertControlStore(coll, 0, CERT_STORE_CTRL_COMMIT, NULL));
    CHECK(pCertAddStoreToCollection(coll, mem, 0, 0));
    CHECK(!pCertControlStore(coll, 0, CERT_STORE_CTRL_COMMIT, NULL));
    CHECK(GetLastError() == ERROR_CALL_NOT_IMPLEMENTED);
    pCertRemoveStoreFromCollection(coll, mem);

    WCHAR self[MAX_PATH];
    DWORD n = GetModuleFileNameW(NULL, self, MAX_PATH);
    CHECK(n > 3 && n < MAX_PATH && (self[0] == 'C' || self[0] == 'c') && self[1] == ':' && self[2] == '\\');
    HANDLE f = CreateFileW(self, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(f != INVALID_HANDLE_VALUE);
    DWORD bytes = GetFileSize(f, NULL), got = 0;
    CHECK(bytes >= sizeof(fixture) && bytes < (16U << 20));
    BYTE *memory = HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, bytes);
    CHECK(memory && ReadFile(f, memory, bytes, &got, NULL) && got == bytes);
    DWORD at = 0;
    while (at <= bytes - sizeof(fixture) &&
           (memory[at] != fixture[0] || memcmp(memory + at, fixture, sizeof(fixture))))
        at++;
    CHECK(at > 0 && at <= bytes - sizeof(fixture));
    CHECK(HeapFree(GetProcessHeap(), 0, memory));
    at += PREFIX;
    CHECK(SetFilePointer(f, at, NULL, FILE_BEGIN) == at);
    CHECK(!pCertOpenStore(CERT_STORE_PROV_FILE, 0, 0,
                          CERT_STORE_READONLY_FLAG | CERT_FILE_STORE_COMMIT_ENABLE_FLAG, f));
    CHECK(GetLastError() == (DWORD)E_INVALIDARG);
    HCERTSTORE cache = pCertOpenStore(CERT_STORE_PROV_FILE, 0, 0, CERT_STORE_READONLY_FLAG, f);
    CHECK(cache);
    CHECK(SetFilePointer(f, 0, NULL, FILE_CURRENT) == at + STREAM);
    BYTE tail[6] = {0};
    CHECK(ReadFile(f, tail, sizeof tail, &got, NULL) && got == sizeof tail && !memcmp(tail, "<tail>", 6));
    CHECK(pCertAddStoreToCollection(coll, cache, 0, 5));
    PCCERT_CONTEXT original = pCertEnumCertificatesInStore(cache, NULL);
    CHECK(original && original->hCertStore == cache && original->cbCertEncoded == DER);
    CHECK(!memcmp(original->pbCertEncoded, fixture + PREFIX + 20, DER));
    CHECK(update(mem, cache, 1, 0));
    PCCERT_CONTEXT saved = pCertEnumCertificatesInStore(mem, NULL);
    CHECK(saved && saved->hCertStore == mem && saved->pCertInfo != original->pCertInfo);
    CHECK(pCertDeleteCertificateFromStore(original));
    CHECK(!pCertEnumCertificatesInStore(cache, NULL));
    CHECK(update(mem, cache, 0, 1) && !pCertEnumCertificatesInStore(mem, NULL));
    CHECK(!pCertControlStore(cache, 0, CERT_STORE_CTRL_COMMIT, NULL));
    CHECK(GetLastError() == ERROR_CALL_NOT_IMPLEMENTED);
    CHECK(pCertControlStore(coll, 0, CERT_STORE_CTRL_RESYNC, NULL));
    CHECK(SetFilePointer(f, 0, NULL, FILE_CURRENT) == at + STREAM + sizeof tail);
    CHECK(CloseHandle(f));
    PCCERT_CONTEXT next = pCertEnumCertificatesInStore(cache, NULL);
    CHECK(next && next->hCertStore == cache && next->cbCertEncoded == DER);
    CHECK(pCertDeleteCertificateFromStore(next));
    CHECK(pCertControlStore(cache, 0, CERT_STORE_CTRL_RESYNC, NULL));
    CHECK(update(mem, cache, 0, 0));
    next = pCertEnumCertificatesInStore(mem, NULL);
    CHECK(next && !pCertEnumCertificatesInStore(mem, next));
    CHECK(
        pCertAddEncodedCertificateToStore(cache, 1, fixture + PREFIX + 20, DER, CERT_STORE_ADD_ALWAYS, NULL));
    next = pCertEnumCertificatesInStore(cache, NULL);
    CHECK(next);
    next = pCertEnumCertificatesInStore(cache, next);
    CHECK(next && pCertFreeCertificateContext(next));
    CHECK(pCertControlStore(cache, 0, CERT_STORE_CTRL_RESYNC, NULL));
    next = pCertEnumCertificatesInStore(cache, NULL);
    CHECK(next && !pCertEnumCertificatesInStore(cache, next));
    CHECK(pCertCloseStore(cache, 0));
    CHECK(pCertControlStore(coll, 0, CERT_STORE_CTRL_RESYNC, NULL));
    CHECK(pCertCloseStore(coll, 0));
    CHECK(!update(mem, cache, 0, 0) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(pCertCloseStore(mem, 0));
    CHECK(saved->cbCertEncoded == DER && !memcmp(saved->pbCertEncoded, fixture + PREFIX + 20, DER));
    CHECK(pCertFreeCertificateContext(saved));
    puts("PASS crypt32_update");
    return 0;
}
