// Read-only WinTrust object codecs and catalogue API boundaries.
// API layouts from Wine 12.0-rc2 include/{wintrust,mscat}.h and
// dlls/wintrust/register.c. Copyright 2004 Francois Gouget and
// Copyright 2006 Paul Vriens. LGPL-2.1-or-later, see LICENSE-LGPL-2.1.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <wincrypt.h>
#include <wintrust.h>
#include <mscat.h>

typedef BOOL(WINAPI *encode_fn)(DWORD, LPCSTR, const void *, BYTE *, DWORD *);
typedef BOOL(WINAPI *decode_fn)(DWORD, LPCSTR, const BYTE *, DWORD, DWORD, void *, DWORD *);
typedef BOOL(WINAPI *is_catalog_fn)(HANDLE, LPWSTR);

_Static_assert(sizeof(SPC_SIGINFO) == 40 && offsetof(SPC_SIGINFO, gSIPGuid) == 4 &&
                   offsetof(SPC_SIGINFO, dwReserved5) == 36,
               "SIP metadata");
_Static_assert(sizeof(SPC_SP_AGENCY_INFO) == 32 && offsetof(SPC_SP_AGENCY_INFO, pLogoImage) == 16, "agency");
_Static_assert(sizeof(SPC_IMAGE) == 72 && offsetof(SPC_IMAGE, GifFile) == 56, "image");
_Static_assert(sizeof(CRYPTCATMEMBER) == 104 && offsetof(CRYPTCATMEMBER, pIndirectData) == 48,
               "catalog member");
_Static_assert(sizeof(CRYPTCATATTRIBUTE) == 40 && offsetof(CRYPTCATATTRIBUTE, pbValue) == 24,
               "catalog attribute");

int main(void) {
    HMODULE wintrust = LoadLibraryW(L"wintrust.dll");
    HMODULE mscat = LoadLibraryW(L"mscat32.dll");
    HMODULE crypt = LoadLibraryW(L"crypt32.dll");
    CHECK(wintrust && mscat && crypt);
    encode_fn agency_encode = (void *)GetProcAddress(wintrust, "WVTAsn1SpcSpAgencyInfoEncode");
    decode_fn agency_decode = (void *)GetProcAddress(wintrust, "WVTAsn1SpcSpAgencyInfoDecode");
    encode_fn sip_encode = (void *)GetProcAddress(wintrust, "WVTAsn1SpcSigInfoEncode");
    decode_fn sip_decode = (void *)GetProcAddress(wintrust, "WVTAsn1SpcSigInfoDecode");
    CHECK(agency_encode && agency_decode && sip_encode && sip_decode);
    __typeof__(&CryptEncodeObject) object_encode = (void *)GetProcAddress(crypt, "CryptEncodeObject");
    __typeof__(&CryptDecodeObject) object_decode = (void *)GetProcAddress(crypt, "CryptDecodeObject");
    CHECK(object_encode && object_decode);

    SPC_LINK policy = {0};
    policy.dwLinkChoice = SPC_URL_LINK_CHOICE;
    policy.pwszUrl = L"u";
    BYTE pixels[] = {1, 2, 3};
    SPC_IMAGE image = {0};
    image.GifFile.cbData = sizeof(pixels);
    image.GifFile.pbData = pixels;
    SPC_SP_AGENCY_INFO agency = {&policy, L"Q", &image, NULL};
    BYTE reference[] = {0x30, 18, 0xa0, 3, 0x80, 1, 'u', 0xa1, 4, 0x80, 2, 0, 'Q', 0xa2, 5, 0x84, 3, 1, 2, 3};
    BYTE der[64], out[192];
    DWORD size = sizeof(der) - 1;
    CHECK(agency_encode(1, SPC_SP_AGENCY_INFO_STRUCT, &agency, der + 1, &size));
    CHECK(size == sizeof(reference) && !memcmp(der + 1, reference, size));
    DWORD need = sizeof(out) - 1;
    CHECK(
        agency_decode(1, SPC_SP_AGENCY_INFO_OBJID, der + 1, size, CRYPT_DECODE_NOCOPY_FLAG, out + 1, &need));
    CHECK(need == 160);
    SPC_SP_AGENCY_INFO unpacked;
    SPC_IMAGE logo;
    memcpy(&unpacked, out + 1, sizeof(unpacked));
    CHECK(!unpacked.pLogoLink && unpacked.pLogoImage);
    CHECK(!memcmp(unpacked.pwszPolicyDisplayText, L"Q", 4));
    memcpy(&logo, unpacked.pLogoImage, sizeof(logo));
    CHECK(logo.GifFile.cbData == 3 && logo.GifFile.pbData == der + 18);
    need = sizeof(out) - 1;
    CHECK(object_decode(1, SPC_SP_AGENCY_INFO_STRUCT, der + 1, size, 0, out + 1, &need));
    CHECK(need == 168);
    size = sizeof(der) - 1;
    CHECK(object_encode(1, SPC_SP_AGENCY_INFO_OBJID, out + 1, der + 1, &size));
    CHECK(size == sizeof(reference) && !memcmp(der + 1, reference, size));
    BYTE malformed[] = {0x30, 4, 0xa2, 2, 0x30, 0};
    CHECK(!agency_decode(1, SPC_SP_AGENCY_INFO_STRUCT, malformed, sizeof(malformed), 0, NULL, &need));
    CHECK(GetLastError() == (DWORD)CRYPT_E_ASN1_CORRUPT);

    SPC_SIGINFO sip = {0};
    sip.dwSipVersion = 1;
    sip.gSIPGuid.Data1 = 0x33221100;
    sip.dwReserved5 = 128;
    size = sizeof(der);
    CHECK(sip_encode(1, SPC_SIGINFO_OBJID, &sip, der, &size));
    CHECK(size == 39 && der[5] == 4 && der[6] == 16 && der[8] == 0x11 && der[10] == 0x33);
    CHECK(der[35] == 2 && der[36] == 2 && der[37] == 0 && der[38] == 0x80);
    need = sizeof(out) - 1;
    CHECK(sip_decode(1, SPC_SIGINFO_STRUCT, der, size, 0, out + 1, &need));
    CHECK(need == sizeof(sip) && !memcmp(out + 1, &sip, sizeof(sip)));
    CHECK(object_decode(1, SPC_SIGINFO_OBJID, der, size, 0, out + 1, &need));
    CHECK(!memcmp(out + 1, &sip, sizeof(sip)));
    der[6] = 15;
    CHECK(!sip_decode(1, SPC_SIGINFO_STRUCT, der, size, 0, NULL, &need));
    CHECK(GetLastError() == (DWORD)CRYPT_E_BAD_ENCODE);

    const char *names[] = {"CryptCATOpen",
                           "CryptCATClose",
                           "CryptCATEnumerateMember",
                           "CryptCATEnumerateAttr",
                           "CryptCATEnumerateCatAttr",
                           "CryptCATGetMemberInfo",
                           "CryptCATGetAttrInfo",
                           "CryptCATGetCatAttrInfo",
                           "IsCatalogFile"};
    for (int i = 0; i < 9; i++) {
        CHECK(GetProcAddress(mscat, names[i]));
        CHECK(GetProcAddress(wintrust, names[i]));
    }
    __typeof__(&CryptCATOpen) catopen = (void *)GetProcAddress(mscat, "CryptCATOpen");
    __typeof__(&CryptCATClose) catclose = (void *)GetProcAddress(mscat, "CryptCATClose");
    is_catalog_fn classify = (void *)GetProcAddress(wintrust, "IsCatalogFile");
    CHECK(catopen(NULL, CRYPTCAT_OPEN_EXISTING, 0, 0, 0) == INVALID_HANDLE_VALUE);
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!catclose(INVALID_HANDLE_VALUE) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!classify(NULL, NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(FreeLibrary(crypt));
    CHECK(FreeLibrary(mscat));
    CHECK(FreeLibrary(wintrust));
    puts("wintrust_metadata: OK");
    puts("PASS wintrust_metadata");
    return 0;
}
