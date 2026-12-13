#undef _WIN32_WINNT
#include "check.h"
#include <wincrypt.h>

#define LOAD(name)                                                             \
    __typeof__(&name) p##name = (__typeof__(&name))GetProcAddress(dll, #name); \
    CHECK(p##name)

static BOOL WINAPI visit(DWORD encoding, LPCSTR group, LPCSTR oid, DWORD count, const DWORD types[],
                         LPCWSTR const names[], const BYTE *const values[], const DWORD sizes[], void *arg) {
    static const WCHAR symbol[] = L"WVTAsn1SpcSigInfoEncode";
    if (!arg || encoding != X509_ASN_ENCODING || count != 2 || strcmp(group, "CryptDllEncodeObject") ||
        strcmp(oid, "#2130") || types[0] != REG_SZ || types[1] != REG_SZ || wcscmp(names[0], L"FuncName") ||
        wcscmp(names[1], L"Dll") || sizes[0] != sizeof(symbol) || memcmp(values[0], symbol, sizeof(symbol)) ||
        sizes[1] != sizeof(L"WINTRUST.DLL") || memcmp(values[1], L"WINTRUST.DLL", sizes[1]))
        return FALSE;
    ++*(DWORD *)arg;
    return TRUE;
}

int main(void) {
    HMODULE dll = LoadLibraryW(L"crypt32.dll");
    CHECK(dll);
    LOAD(CryptHashMessage);
    LOAD(CryptVerifyMessageHash);
    LOAD(CryptVerifyDetachedMessageHash);
    LOAD(CryptMsgOpenToEncode);
    LOAD(CryptMsgOpenToDecode);
    LOAD(CryptMsgCalculateEncodedLength);
    LOAD(CryptMsgUpdate);
    LOAD(CryptMsgControl);
    LOAD(CryptMsgGetParam);
    LOAD(CryptMsgDuplicate);
    LOAD(CryptMsgClose);
    LOAD(CryptEnumOIDFunction);
    LOAD(CertFindSubjectInCTL);

    static const BYTE abc[] = {'a', 'b', 'c'};
    static const BYTE sha256[] = {0xba, 0x78, 0x16, 0xbf, 0x8f, 0x01, 0xcf, 0xea, 0x41, 0x41, 0x40,
                                  0xde, 0x5d, 0xae, 0x22, 0x23, 0xb0, 0x03, 0x61, 0xa3, 0x96, 0x17,
                                  0x7a, 0x9c, 0xb4, 0x10, 0xff, 0x61, 0xf2, 0x00, 0x15, 0xad};
    CRYPT_HASH_MESSAGE_PARA para = {0};
    para.cbSize = sizeof(para);
    para.dwMsgEncodingType = PKCS_7_ASN_ENCODING;
    para.HashAlgorithm.pszObjId = (LPSTR)szOID_NIST_sha256;
    CMSG_HASHED_ENCODE_INFO info = {0};
    info.cbSize = sizeof(info);
    info.HashAlgorithm = para.HashAlgorithm;
    const BYTE *slices[] = {abc, abc + 1};
    DWORD lengths[] = {3, 2};
    DWORD size = 0, n = 0;
    BYTE encoded[128], digest[32], content[3];
    CHECK(pCryptHashMessage(&para, FALSE, 1, slices, lengths, NULL, &size, NULL, &n));
    CHECK(n == sizeof(digest) && size <= sizeof(encoded));
    CHECK(pCryptMsgCalculateEncodedLength(PKCS_7_ASN_ENCODING, 0, CMSG_HASHED, &info, NULL, 3) == size);
    CHECK(pCryptHashMessage(&para, FALSE, 1, slices, lengths, encoded, &size, digest, &n));
    CHECK(!memcmp(digest, sha256, sizeof(sha256)));
    HCRYPTMSG decoder = pCryptMsgOpenToDecode(PKCS_7_ASN_ENCODING, 0, 0, 0, NULL, NULL);
    CHECK(decoder && pCryptMsgUpdate(decoder, encoded, size, TRUE));
    CHECK(pCryptMsgControl(decoder, 0, CMSG_CTRL_VERIFY_HASH, NULL));
    CHECK(pCryptMsgClose(decoder));
    n = 2;
    CHECK(!pCryptVerifyMessageHash(&para, encoded, size, content, &n, NULL, NULL));
    CHECK(n == 3 && GetLastError() == ERROR_MORE_DATA);
    CHECK(pCryptVerifyMessageHash(&para, encoded, size, content, &n, NULL, NULL));
    CHECK(!memcmp(content, abc, sizeof(abc)));
    encoded[size - 1] ^= 1;
    CHECK(!pCryptVerifyMessageHash(&para, encoded, size, NULL, NULL, NULL, NULL));
    CHECK(GetLastError() == (DWORD)CRYPT_E_HASH_VALUE);

    HCRYPTMSG encoder =
        pCryptMsgOpenToEncode(PKCS_7_ASN_ENCODING, CMSG_DETACHED_FLAG, CMSG_HASHED, &info, NULL, NULL);
    CHECK(encoder && pCryptMsgUpdate(encoder, abc, 1, FALSE));
    HCRYPTMSG other = pCryptMsgDuplicate(encoder);
    CHECK(other == encoder && pCryptMsgClose(encoder));
    CHECK(pCryptMsgUpdate(other, abc + 1, 2, TRUE));
    size = sizeof(encoded);
    CHECK(pCryptMsgGetParam(other, CMSG_CONTENT_PARAM, 0, encoded, &size));
    CHECK(!pCryptMsgUpdate(other, NULL, 0, TRUE) && GetLastError() == (DWORD)CRYPT_E_MSG_ERROR);
    CHECK(pCryptMsgClose(other));
    lengths[0] = 1;
    n = sizeof(digest);
    memset(digest, 0, sizeof(digest));
    CHECK(pCryptVerifyDetachedMessageHash(&para, encoded, size, 2, slices, lengths, digest, &n));
    CHECK(n == sizeof(digest) && !memcmp(digest, sha256, sizeof(digest)));
    lengths[1] = 1;
    CHECK(!pCryptVerifyDetachedMessageHash(&para, encoded, size, 2, slices, lengths, NULL, NULL));
    CHECK(GetLastError() == (DWORD)CRYPT_E_HASH_VALUE);

    CTL_ENTRY entries[2] = {0};
    CTL_INFO ctl_info = {0};
    CTL_CONTEXT ctl = {0};
    CTL_ANY_SUBJECT_INFO subject = {0};
    ctl_info.SubjectAlgorithm = para.HashAlgorithm;
    ctl_info.cCTLEntry = 2;
    ctl_info.rgCTLEntry = entries;
    ctl.pCtlInfo = &ctl_info;
    subject.SubjectAlgorithm = para.HashAlgorithm;
    subject.SubjectIdentifier.cbData = sizeof(digest);
    subject.SubjectIdentifier.pbData = digest;
    entries[1].SubjectIdentifier.cbData = sizeof(sha256);
    entries[1].SubjectIdentifier.pbData = (BYTE *)sha256;
    CHECK(pCertFindSubjectInCTL(0, CTL_ANY_SUBJECT_TYPE, &subject, &ctl, 0) == entries + 1);
    subject.SubjectIdentifier.cbData--;
    CHECK(!pCertFindSubjectInCTL(0, CTL_ANY_SUBJECT_TYPE, &subject, &ctl, 0));
    CHECK(GetLastError() == (DWORD)CRYPT_E_NOT_FOUND);

    DWORD calls = 0;
    CHECK(pCryptEnumOIDFunction(CRYPT_MATCH_ANY_ENCODING_TYPE, "cryptdllencodeobject", (LPCSTR)2130, 0,
                                &calls, visit));
    CHECK(calls == 1);
    puts("crypt32 unkeyed message bytes, CTL subject lookup and OID callback passed");
    puts("PASS crypt32_msg");
    return 0;
}
