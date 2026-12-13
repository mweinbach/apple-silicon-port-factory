#undef _WIN32_WINNT
#include "check.h"
#include <wincrypt.h>

#define LOAD(name)                                                             \
    __typeof__(&name) p##name = (__typeof__(&name))GetProcAddress(dll, #name); \
    CHECK(p##name)

static const char local_oid[] = "1.3.6.1.4.1.55555.83";
static __typeof__(&CryptInitOIDFunctionSet) init_set;
static __typeof__(&CryptGetOIDFunctionAddress) find_address;
static DWORD called;

static BOOL put(BYTE byte, BYTE *out, DWORD *size) {
    if (!size)
        return FALSE;
    if (out && *size < 1) {
        *size = 1;
        SetLastError(ERROR_MORE_DATA);
        return FALSE;
    }
    if (out)
        *out = byte;
    *size = 1;
    return TRUE;
}

static BOOL WINAPI encode(DWORD encoding, LPCSTR type, const void *info, BYTE *out, DWORD *size) {
    void *target = NULL;
    HCRYPTOIDFUNCADDR reference = NULL;
    HCRYPTOIDFUNCSET set = init_set(CRYPT_OID_ENCODE_OBJECT_FUNC, 0);
    if (!set || encoding != X509_ASN_ENCODING || !info || strcmp(type, local_oid) ||
        !find_address(set, encoding, type, CRYPT_GET_INSTALLED_OID_FUNC_FLAG, &target, &reference) ||
        target != (void *)encode || reference)
        return FALSE;
    ++called;
    return put(*(const BYTE *)info ^ 0xff, out, size);
}

static BOOL WINAPI decode(DWORD encoding, LPCSTR type, const BYTE *data, DWORD length, DWORD flags,
                          PCRYPT_DECODE_PARA parameters, void *out, DWORD *size) {
    if (encoding != X509_ASN_ENCODING || strcmp(type, local_oid) || !data || length != 1 ||
        flags != CRYPT_DECODE_NOCOPY_FLAG || parameters)
        return FALSE;
    ++called;
    return put(*data ^ 0xff, out, size);
}

static BOOL WINAPI format(DWORD encoding, DWORD kind, DWORD flags, void *params, LPCSTR type,
                          const BYTE *data, DWORD length, void *out, DWORD *size) {
    if (encoding != X509_ASN_ENCODING || kind != 42 || flags != CRYPT_FORMAT_STR_NO_HEX ||
        params != &called || strcmp(type, local_oid) || !data || length != 1 || *data != 0xbe || !size)
        return FALSE;
    ++called;
    DWORD required = sizeof(L"A");
    if (out && *size < required) {
        *size = required;
        SetLastError(ERROR_MORE_DATA);
        return FALSE;
    }
    if (out)
        memcpy(out, L"A", required);
    *size = required;
    return TRUE;
}

int main(void) {
    HMODULE dll = LoadLibraryW(L"crypt32.dll");
    CHECK(dll);
    LOAD(CryptInitOIDFunctionSet);
    LOAD(CryptInstallOIDFunctionAddress);
    LOAD(CryptGetOIDFunctionAddress);
    LOAD(CryptEncodeObjectEx);
    LOAD(CryptDecodeObjectEx);
    LOAD(CryptFormatObject);
    LOAD(CryptHashMessage);
    LOAD(CryptDecodeMessage);
    init_set = pCryptInitOIDFunctionSet;
    find_address = pCryptGetOIDFunctionAddress;
    CRYPT_OID_FUNC_ENTRY entry = {local_oid, (void *)encode};
    CHECK(pCryptInstallOIDFunctionAddress(NULL, 1, CRYPT_OID_ENCODE_OBJECT_FUNC, 1, &entry, 0));
    entry.pvFuncAddr = (void *)decode;
    CHECK(pCryptInstallOIDFunctionAddress(NULL, 1, CRYPT_OID_DECODE_OBJECT_EX_FUNC, 1, &entry, 0));
    entry.pvFuncAddr = (void *)format;
    CHECK(pCryptInstallOIDFunctionAddress(NULL, 1, CRYPT_OID_FORMAT_OBJECT_FUNC, 1, &entry, 0));
    BYTE input = 'A', result = 0;
    BYTE *encoded = NULL;
    DWORD size = 0;
    CHECK(pCryptEncodeObjectEx(1, local_oid, &input, CRYPT_ENCODE_ALLOC_FLAG, NULL, &encoded, &size));
    CHECK(size == 1 && encoded && *encoded == 0xbe && called == 2);
    CHECK(pCryptDecodeObjectEx(1, local_oid, encoded, size, CRYPT_DECODE_NOCOPY_FLAG, NULL, &result, &size));
    CHECK(size == 1 && result == 'A' && called == 3);
    BYTE text[6];
    memset(text, 0xcc, sizeof(text));
    CHECK(
        !pCryptFormatObject(1, 42, CRYPT_FORMAT_STR_NO_HEX, &called, local_oid, encoded, 1, text + 1, &size));
    CHECK(GetLastError() == ERROR_MORE_DATA && size == 4 && called == 4);
    CHECK(
        pCryptFormatObject(1, 42, CRYPT_FORMAT_STR_NO_HEX, &called, local_oid, encoded, 1, text + 1, &size));
    CHECK(called == 5 && !memcmp(text + 1, L"A", 4) && text[0] == 0xcc && text[5] == 0xcc);
    CHECK(!LocalFree(encoded));

    CRYPT_HASH_MESSAGE_PARA hash = {0};
    hash.cbSize = sizeof(hash);
    hash.dwMsgEncodingType = PKCS_7_ASN_ENCODING;
    hash.HashAlgorithm.pszObjId = (LPSTR)szOID_NIST_sha256;
    const BYTE bytes[] = {0x41, 0x42, 0x43};
    const BYTE *part = bytes;
    DWORD length = sizeof(bytes);
    BYTE blob[128], raw[5];
    DWORD n = sizeof(blob);
    CHECK(pCryptHashMessage(&hash, FALSE, 1, &part, &length, blob, &n, NULL, NULL));
    CHECK(n > 32 && n <= sizeof(blob));
    DWORD type = 0, inner = 0;
    PCCERT_CONTEXT exchange = (PCCERT_CONTEXT)(uintptr_t)1;
    PCCERT_CONTEXT signer = (PCCERT_CONTEXT)(uintptr_t)2;
    memset(raw, 0xee, sizeof(raw));
    size = 1;
    CHECK(!pCryptDecodeMessage(CMSG_DATA_FLAG, NULL, NULL, 0, blob, n, 0, &type, &inner, raw + 1, &size,
                               &exchange, &signer));
    CHECK(!exchange && !signer && GetLastError() == (DWORD)CRYPT_E_INVALID_MSG_TYPE);
    CHECK(!pCryptDecodeMessage(CMSG_ALL_FLAGS, NULL, NULL, 0, blob, n, 0, &type, &inner, raw + 1, &size,
                               &exchange, &signer));
    CHECK(size == 3 && raw[1] == 0xee && GetLastError() == ERROR_MORE_DATA);
    CHECK(pCryptDecodeMessage(CMSG_HASHED_FLAG, NULL, NULL, 0, blob, n, 0, &type, &inner, raw + 1, &size,
                              &exchange, &signer));
    CHECK(type == CMSG_HASHED && inner == CMSG_DATA && !exchange && !signer);
    CHECK(size == length && !memcmp(raw + 1, bytes, size) && raw[0] == 0xee && raw[4] == 0xee);
    blob[n - 1] ^= 1;
    CHECK(
        !pCryptDecodeMessage(CMSG_ALL_FLAGS, NULL, NULL, 0, blob, n, 0, NULL, NULL, NULL, NULL, NULL, NULL));
    CHECK(GetLastError() == (DWORD)CRYPT_E_HASH_VALUE);
    puts("crypt32 installed codecs and unkeyed CryptDecodeMessage passed");
    puts("PASS crypt32_codecs");
    return 0;
}
