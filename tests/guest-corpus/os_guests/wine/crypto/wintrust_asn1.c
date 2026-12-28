// Caller-owned catalog and SPC codecs, no signature or trust evaluation.
// API and DER cases adapted from Wine 12.0-rc2 dlls/wintrust/{asn.c,tests/asn.c}.
// Copyright 2007 Juan Lang. LGPL-2.1-or-later, see LICENSE-LGPL-2.1.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <wincrypt.h>
#include <wintrust.h>

typedef BOOL(WINAPI *encode_fn)(DWORD, LPCSTR, const void *, BYTE *, DWORD *);
typedef BOOL(WINAPI *decode_fn)(DWORD, LPCSTR, const BYTE *, DWORD, DWORD, void *, DWORD *);

_Static_assert(sizeof(SPC_STATEMENT_TYPE) == 16 && offsetof(SPC_STATEMENT_TYPE, rgpszKeyPurposeId) == 8,
               "statement");
_Static_assert(sizeof(CAT_MEMBERINFO) == 16 && offsetof(CAT_MEMBERINFO, dwCertVersion) == 8, "member");
_Static_assert(sizeof(CAT_NAMEVALUE) == 32 && offsetof(CAT_NAMEVALUE, Value) == 16, "name/value");
_Static_assert(sizeof(SPC_FINANCIAL_CRITERIA) == 8, "criteria");
_Static_assert(sizeof(SPC_LINK) == 40 && offsetof(SPC_LINK, Moniker.SerializedData) == 24, "link");
_Static_assert(sizeof(SPC_PE_IMAGE_DATA) == 32 && offsetof(SPC_PE_IMAGE_DATA, pFile) == 24, "image");
_Static_assert(sizeof(SPC_INDIRECT_DATA_CONTENT) == 64 && offsetof(SPC_INDIRECT_DATA_CONTENT, Digest) == 48,
               "indirect");
_Static_assert(sizeof(SPC_SP_OPUS_INFO) == 24 && offsetof(SPC_SP_OPUS_INFO, pPublisherInfo) == 16, "opus");

int main(void) {
    HMODULE dll = LoadLibraryW(L"wintrust.dll");
    CHECK(dll != NULL);
    struct codec {
        const char *encode_name, *decode_name;
        LPCSTR kind;
        DWORD length, decoded;
        BYTE expected[16];
    } codecs[] = {
#define PAIR(name) "WVTAsn1" #name "Encode", "WVTAsn1" #name "Decode"
        {PAIR(CatMemberInfo), CAT_MEMBERINFO_STRUCT, 7, 24, {0x30, 5, 0x1e, 0, 2, 1, 0}},
        {PAIR(CatNameValue), CAT_NAMEVALUE_STRUCT, 9, 40, {0x30, 7, 0x1e, 0, 2, 1, 0, 4, 0}},
        {PAIR(SpcFinancialCriteriaInfo), SPC_FINANCIAL_CRITERIA_STRUCT, 8, 8, {0x30, 6, 1, 1, 0, 1, 1, 0}},
        {PAIR(SpcLink), SPC_LINK_STRUCT, 2, 42, {0x80, 0}},
        {PAIR(SpcPeImageData), SPC_PE_IMAGE_DATA_STRUCT, 2, 32, {0x30, 0}},
        {PAIR(SpcIndirectDataContent),
         SPC_INDIRECT_DATA_CONTENT_STRUCT,
         14,
         80,
         {0x30, 12, 0x30, 2, 6, 0, 0x30, 6, 0x30, 2, 6, 0, 4, 0}},
        {PAIR(SpcStatementType), SPC_STATEMENT_TYPE_STRUCT, 2, 16, {0x30, 0}},
        {PAIR(SpcSpOpusInfo), SPC_SP_OPUS_INFO_STRUCT, 2, 24, {0x30, 0}},
#undef PAIR
    };
    for (unsigned i = 0; i < sizeof(codecs) / sizeof(codecs[0]); ++i) {
        const struct codec *c = &codecs[i];
        encode_fn encode = (void *)GetProcAddress(dll, c->encode_name);
        decode_fn decode = (void *)GetProcAddress(dll, c->decode_name);
        CHECK(encode && decode);
        BYTE source[65] = {0}, der[24] = {0}, dest[96];
        if (c->kind == SPC_LINK_STRUCT)
            source[1] = SPC_URL_LINK_CHOICE;
        DWORD n = 0;
        CHECK(encode(1, c->kind, source + 1, NULL, &n) && n == c->length);
        CHECK(encode(1, c->kind, source + 1, der + 1, &n));
        CHECK(!memcmp(der + 1, c->expected, c->length));
        DWORD needed = 0;
        CHECK(decode(1, c->kind, der + 1, n, 0, NULL, &needed) && needed == c->decoded);
        memset(dest, 0x5a, sizeof(dest));
        --needed;
        CHECK(!decode(1, c->kind, der + 1, n, 0, dest + 1, &needed));
        CHECK(GetLastError() == ERROR_MORE_DATA && needed == c->decoded && dest[1] == 0x5a);
        CHECK(decode(1, c->kind, der + 1, n, 0, dest + 1, &needed));
        CHECK(dest[0] == 0x5a && dest[needed + 1] == 0x5a);
    }

    decode_fn decode = (void *)GetProcAddress(dll, "WVTAsn1CatNameValueDecode");
    BYTE sample[] = {0x30, 12, 0x1e, 2, 0, 'Z', 2, 1, 0xff, 4, 3, 1, 2, 3};
    BYTE raw[64];
    DWORD n = sizeof(raw) - 1;
    CHECK(decode(1, CAT_NAMEVALUE_OBJID, sample, sizeof(sample), CRYPT_DECODE_NOCOPY_FLAG, raw + 1, &n));
    CAT_NAMEVALUE value;
    memcpy(&value, raw + 1, sizeof(value));
    CHECK(n == 40 && value.fdwFlags == 0xffffffff && value.Value.cbData == 3);
    CHECK(value.Value.pbData == sample + 11 && !memcmp(value.pwszTag, L"Z", 4));
    CHECK(!decode(1, CAT_NAMEVALUE_STRUCT, sample, 4, 0, NULL, &n));
    CHECK(GetLastError() == (DWORD)CRYPT_E_ASN1_EOD);
    CHECK(FreeLibrary(dll));
    puts("wintrust_asn1: OK");
    puts("PASS wintrust_asn1");
    return 0;
}
