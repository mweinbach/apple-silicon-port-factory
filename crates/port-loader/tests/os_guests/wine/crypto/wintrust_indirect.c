// Read-only PE indirect data. Uses only this probe's generated guest image.
// Based on Wine 12.0-rc2 dlls/wintrust/tests/softpub.c and include/mssip.h.
// Copyright 2002 Patrik Stridvall, 2007,2010 Juan Lang, 2010 Andrey Turkin,
// 2016 Mark Jansen. LGPL-2.1-or-later, see LICENSE-LGPL-2.1.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <wincrypt.h>
#include <wintrust.h>
#include <mssip.h>
#include <mscat.h>

_Static_assert(sizeof(SIP_SUBJECTINFO) == 128, "SIP_SUBJECTINFO");
_Static_assert(offsetof(SIP_SUBJECTINFO, DigestAlgorithm) == 56, "input algorithm");
_Static_assert(sizeof(SIP_INDIRECT_DATA) == 64, "SIP_INDIRECT_DATA");
_Static_assert(offsetof(SIP_INDIRECT_DATA, Digest) == 48, "output hash");

#define BIND(dll, var, name)                                    \
    __typeof__(&name) var = (void *)GetProcAddress(dll, #name); \
    CHECK(var != NULL)

static int within(const BYTE *start, DWORD capacity, const void *ptr, size_t size) {
    uintptr_t offset = (uintptr_t)ptr - (uintptr_t)start;
    return offset >= sizeof(SIP_INDIRECT_DATA) && offset <= capacity && size <= capacity - offset;
}

int main(void) {
    HMODULE trust = LoadLibraryW(L"wintrust.dll"), crypt = LoadLibraryW(L"crypt32.dll");
    CHECK(trust && crypt);
    BIND(trust, create, CryptSIPCreateIndirectData);
    BIND(crypt, dispatch, CryptSIPCreateIndirectData);
    BIND(crypt, classify, CryptSIPRetrieveSubjectGuid);
    BIND(crypt, encode, CryptEncodeObject);
    BIND(trust, acquire, CryptCATAdminAcquireContext2);
    BIND(trust, calculate, CryptCATAdminCalcHashFromFileHandle2);
    BIND(trust, release, CryptCATAdminReleaseContext);

    WCHAR self[MAX_PATH];
    DWORD chars = GetModuleFileNameW(NULL, self, MAX_PATH);
    CHECK(chars > 3 && chars < MAX_PATH && (self[0] == 'c' || self[0] == 'C') && self[1] == ':' &&
          self[2] == '\\');
    HANDLE h = CreateFileW(self, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    CHECK(h != INVALID_HANDLE_VALUE && SetFilePointer(h, 17, NULL, FILE_BEGIN) == 17);

    GUID guid = {0};
    const GUID pe = {0xc689aab8, 0x8e78, 0x11d0, {0x8c, 0x47, 0, 0xc0, 0x4f, 0xc2, 0x95, 0xee}};
    CHECK(classify(NULL, h, &guid) && !memcmp(&guid, &pe, 16));
    SIP_SUBJECTINFO si = {0};
    si.cbSize = sizeof(si);
    si.pgSubjectType = &guid;
    si.hFile = h;
    si.DigestAlgorithm.pszObjId = "1.2.3";
    DWORD cap = 1234;
    CHECK(!create(&si, &cap, NULL) && GetLastError() == (DWORD)NTE_BAD_ALGID && cap == 1234);

    static const BYTE image[] = {0x30, 9, 3, 1, 0, 0xa0, 4, 0xa2, 2, 0x80, 0};
    for (int i = 0; i < 2; i++) {
        BYTE digest[32], raw[258], input[129], size[6], der[128];
        DWORD len = i ? 32 : 20, n = sizeof(digest);
        const char *oid = i ? "2.16.840.1.101.3.4.2.1" : "1.3.14.3.2.26";
        HCATADMIN admin = NULL;
        CHECK(acquire(&admin, NULL, i ? L"SHA256" : L"SHA1", NULL, 0) && admin);
        CHECK(calculate(admin, h, &n, digest, 0) && n == len);
        CHECK(release(admin, 0));

        si.hFile = i ? INVALID_HANDLE_VALUE : h;
        si.pwsFileName = i ? self : NULL;
        si.DigestAlgorithm.pszObjId = (char *)oid;
        memcpy(input + 1, &si, sizeof(si));
        SIP_SUBJECTINFO *subject = (void *)(input + 1);
        SIP_INDIRECT_DATA *result = (void *)(raw + 1);
        DWORD *count = (void *)(size + 1);
        memset(raw, 0xa5, sizeof(raw));
        memset(size, 0xcc, sizeof(size));
        CHECK(dispatch(subject, count, NULL));
        DWORD required;
        memcpy(&required, count, sizeof(required));
        CHECK(required > 64 && required < 256);
        cap = required - 1;
        memcpy(count, &cap, sizeof(cap));
        CHECK(!create(subject, count, result) && GetLastError() == ERROR_INSUFFICIENT_BUFFER);
        CHECK(!memcmp(count, &required, sizeof(required)));
        for (unsigned j = 0; j < sizeof(raw); j++)
            CHECK(raw[j] == 0xa5);
        cap = 256;
        memcpy(count, &cap, sizeof(cap));
        CHECK(create(subject, count, result));
        CHECK(!memcmp(count, &cap, sizeof(cap)) && size[0] == 0xcc && size[5] == 0xcc);
        CHECK(raw[0] == 0xa5 && raw[required + 1] == 0xa5);
        SIP_INDIRECT_DATA data;
        memcpy(&data, result, sizeof(data));
        CHECK(within(raw + 1, required, data.Data.pszObjId, sizeof(SPC_PE_IMAGE_DATA_OBJID)));
        CHECK(!strcmp(data.Data.pszObjId, SPC_PE_IMAGE_DATA_OBJID));
        CHECK(within(raw + 1, required, data.Data.Value.pbData, sizeof(image)));
        CHECK(data.Data.Value.cbData == sizeof(image) &&
              !memcmp(data.Data.Value.pbData, image, sizeof(image)));
        CHECK(within(raw + 1, required, data.DigestAlgorithm.pszObjId, strlen(oid) + 1));
        CHECK(!strcmp(data.DigestAlgorithm.pszObjId, oid));
        CHECK(within(raw + 1, required, data.DigestAlgorithm.Parameters.pbData, 2));
        CHECK(data.DigestAlgorithm.Parameters.cbData == 2 &&
              !memcmp(data.DigestAlgorithm.Parameters.pbData, "\x05\x00", 2));
        CHECK(within(raw + 1, required, data.Digest.pbData, len) && data.Digest.cbData == len);
        CHECK(!memcmp(data.Digest.pbData, digest, len));
        n = sizeof(der);
        CHECK(encode(X509_ASN_ENCODING, SPC_INDIRECT_DATA_CONTENT_STRUCT, result, der, &n));
        CHECK(n == (i ? 78 : 62) && der[0] == 0x30 && der[1] == n - 2 &&
              !memcmp(der + 16, image, sizeof(image)));
        CHECK(der[n - len - 2] == 4 && der[n - len - 1] == len && !memcmp(der + n - len, digest, len));
        CHECK(SetFilePointer(h, 0, NULL, FILE_CURRENT) == 17);
    }
    CHECK(CloseHandle(h));
    CHECK(FreeLibrary(crypt));
    CHECK(FreeLibrary(trust));
    puts("wintrust_indirect: OK");
    puts("PASS wintrust_indirect");
    return 0;
}
