// Structural dispatch only. Never load key material or verify signatures.
#undef _WIN32_WINNT
#include "check.h"
#include <wincrypt.h>
#define LOAD(name)                                                  \
    __typeof__(&name) p##name = (void *)GetProcAddress(dll, #name); \
    CHECK(p##name)
_Static_assert(sizeof(CRYPT_DATA_BLOB) == 16, "Win64 blob");
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE dll = LoadLibraryW(L"crypt32.dll");
    CHECK(dll);
    LOAD(CryptQueryObject);
    LOAD(PFXIsPFXBlob);
    WCHAR self[MAX_PATH];
    DWORD n = GetModuleFileNameW(NULL, self, MAX_PATH);
    CHECK(n > 3 && n < MAX_PATH && (self[0] == 'C' || self[0] == 'c') && self[1] == ':' && self[2] == '\\');
    HCERTSTORE store = (void *)1;
    HCRYPTMSG message = (void *)1;
    const void *context = (void *)1;
    DWORD kind = 0xaaaaaaaa, fmt = 0, enc = 0;
    CHECK(!pCryptQueryObject(CERT_QUERY_OBJECT_FILE, self, CERT_QUERY_CONTENT_FLAG_PKCS7_SIGNED_EMBED,
                             CERT_QUERY_FORMAT_FLAG_BINARY, 0, &enc, &kind, &fmt, &store, &message,
                             &context));
    CHECK(GetLastError() == (DWORD)CRYPT_E_NO_MATCH);
    CHECK(!store && !message && !context && fmt == CERT_QUERY_FORMAT_BINARY);
    BYTE odd[33];
    memset(odd, 0xa5, sizeof(odd));
    CHECK(!pCryptQueryObject(CERT_QUERY_OBJECT_FILE, self, CERT_QUERY_CONTENT_FLAG_ALL,
                             CERT_QUERY_FORMAT_FLAG_ALL, 0, NULL, NULL, NULL, (HCERTSTORE *)(odd + 1),
                             (HCRYPTMSG *)(odd + 7), NULL));
    CHECK(GetLastError() == (DWORD)E_INVALIDARG);
    for (int i = 0; i < 33; i++)
        CHECK(odd[i] == 0xa5);
    CHECK(!pCryptQueryObject(CERT_QUERY_OBJECT_FILE, L"C:\\..\\outside.der", CERT_QUERY_CONTENT_FLAG_CERT,
                             CERT_QUERY_FORMAT_FLAG_ALL, 0, NULL, NULL, NULL, NULL, NULL, NULL));
    CHECK(GetLastError() == ERROR_INVALID_NAME);

    BYTE packet[] = {0x30, 5, 2, 1, 3, 0x30, 0};
    CRYPT_DATA_BLOB blob = {sizeof(packet), packet};
    BYTE arg[17];
    memcpy(arg + 1, &blob, sizeof(blob));
    CHECK(pPFXIsPFXBlob((CRYPT_DATA_BLOB *)(arg + 1)));
    store = message = (void *)1;
    context = (void *)1;
    CHECK(pCryptQueryObject(CERT_QUERY_OBJECT_BLOB, arg + 1, CERT_QUERY_CONTENT_FLAG_ALL,
                            CERT_QUERY_FORMAT_FLAG_BINARY, 0, (DWORD *)(odd + 1), (DWORD *)(odd + 5),
                            (DWORD *)(odd + 9), &store, &message, &context));
    memcpy(&enc, odd + 1, 4);
    memcpy(&kind, odd + 5, 4);
    memcpy(&fmt, odd + 9, 4);
    CHECK(enc == X509_ASN_ENCODING && kind == CERT_QUERY_CONTENT_PFX && fmt == CERT_QUERY_FORMAT_BINARY);
    CHECK(odd[0] == 0xa5 && odd[13] == 0xa5 && !store && !message && !context);
    CHECK(!pCryptQueryObject(CERT_QUERY_OBJECT_BLOB, arg + 1, CERT_QUERY_CONTENT_FLAG_PFX_AND_LOAD,
                             CERT_QUERY_FORMAT_FLAG_BINARY, 0, NULL, NULL, NULL, &store, &message, &context));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED && !store && !message && !context);
    packet[4] = 2;
    CHECK(!pCryptQueryObject(CERT_QUERY_OBJECT_BLOB, arg + 1, CERT_QUERY_CONTENT_FLAG_PFX,
                             CERT_QUERY_FORMAT_FLAG_BINARY, 0, NULL, NULL, NULL, NULL, NULL, NULL));
    CHECK(GetLastError() == (DWORD)CRYPT_E_NO_MATCH);
    puts("PASS crypt32_queryfile");
    return 0;
}
