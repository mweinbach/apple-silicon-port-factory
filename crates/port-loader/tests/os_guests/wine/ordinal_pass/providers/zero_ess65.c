// Dynamic Win64 guest test for verified S/MIME ESS ASN.1 codecs in inetcomm.dll
// implemented in crates/win32-rt/src/misc/inetcomm/ess65.rs (12 exports):
//   EssContentHint{Decode,Encode}Ex
//   EssKeyExchPreference{Decode,Encode}Ex
//   EssMLHistory{Decode,Encode}Ex
//   EssReceipt{Decode,Encode}Ex
//   EssReceiptRequest{Decode,Encode}Ex
//   EssSecurityLabel{Decode,Encode}Ex
// Strictly guest-local: custom allocator callbacks, LocalAlloc/LocalFree, and DER checks.
#undef _WIN32_WINNT
#include "check.h"
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#define GET(lib, type, name) type p##name = (type)(void *)GetProcAddress((lib), #name); CHECK(p##name)

#define ESS_X509_ASN_ENCODING       0x00000001UL
#define ESS_DECODE_NOCOPY_FLAG      0x00000001UL
#define ESS_ENCODE_ALLOC_FLAG       0x00008000UL
#define ESS_DECODE_ALLOC_FLAG       0x00008000UL

#define ESS_ERR_INVALID_PARAMETER   87UL
#define ESS_ERR_MORE_DATA           234UL
#define ESS_CRYPT_E_ASN1_EOD        0x80093102UL
#define ESS_CRYPT_E_ASN1_BADTAG     0x8009310BUL

typedef struct {
    DWORD cbData;
    DWORD _pad;
    BYTE *pbData;
} EssBlob;

typedef struct {
    DWORD cbSize;
    DWORD _pad;
    void *(WINAPI *pfnAlloc)(size_t cbSize);
    void  (WINAPI *pfnFree)(void *pv);
} EssAllocPara;

typedef struct {
    LPWSTR pwszContentDescription; // +0x00
    LPSTR  pszContentType;         // +0x08
} EssContentHints;

typedef struct {
    LPSTR   pszKeyAttrId; // +0x00
    EssBlob KeyAttr;      // +0x08
} EssOtherKeyAttr;

typedef struct {
    DWORD            dwChoice;     // +0x00 (1=IssuerSerial, 2=RecipientKeyId, 3=SubjectAltKeyId)
    DWORD            _pad;         // +0x04
    EssBlob          Blob;         // +0x08
    EssBlob          SerialNumber; // +0x18
    FILETIME         Date;         // +0x28
    EssOtherKeyAttr *pOther;       // +0x30
} EssKeyExchPref;

typedef struct {
    DWORD    dwChoice;       // +0x00 (1=IssuerSerial, 2=SubjectKeyId)
    DWORD    _pad;           // +0x04
    EssBlob  SerialNumber;   // +0x08
    EssBlob  Issuer;         // +0x18
    EssBlob  SubjectKeyId;   // +0x28
    FILETIME ExpandTime;     // +0x38
    DWORD    dwPolicyChoice; // +0x40 (0=absent, 1=none, 2=insteadOf, 3=inAdditionTo)
    DWORD    cNames;         // +0x44
    EssBlob *rgNames;        // +0x48
} EssMlData;

typedef struct {
    DWORD      cMLData;  // +0x00
    DWORD      _pad;     // +0x04
    EssMlData *rgMLData; // +0x08
} EssMlHistory;

typedef struct {
    LONG    Version;                  // +0x00
    DWORD   _pad;                     // +0x04
    LPSTR   pszContentType;           // +0x08
    EssBlob SignedContentIdentifier;  // +0x10
    EssBlob OriginatorSignatureValue; // +0x20
} EssReceipt;

typedef struct {
    EssBlob  SignedContentIdentifier; // +0x00
    LONG     AllOrFirstTier;          // +0x10
    DWORD    cReceiptsFrom;           // +0x14
    EssBlob *rgReceiptsFrom;          // +0x18
    DWORD    cReceiptsTo;             // +0x20
    DWORD    _pad;                    // +0x24
    EssBlob *rgReceiptsTo;            // +0x28
} EssReceiptRequest;

typedef struct {
    LPSTR   pszObjId; // +0x00
    EssBlob Value;    // +0x08
} EssSecurityCategory;

typedef struct {
    LPSTR                pszObjId;           // +0x00
    BOOL                 fHasClassification; // +0x08
    DWORD                dwClassification;   // +0x0c
    LPWSTR               pwszPrivacyMark;    // +0x10
    DWORD                cCategories;        // +0x18
    DWORD                _pad;               // +0x1c
    EssSecurityCategory *rgCategories;       // +0x20
} EssSecurityLabel;

_Static_assert(sizeof(EssBlob) == 0x10, "EssBlob size");
_Static_assert(sizeof(EssAllocPara) == 0x18, "EssAllocPara size");
_Static_assert(sizeof(EssContentHints) == 0x10, "EssContentHints size");
_Static_assert(sizeof(EssOtherKeyAttr) == 0x18, "EssOtherKeyAttr size");
_Static_assert(sizeof(EssKeyExchPref) == 0x38, "EssKeyExchPref size");
_Static_assert(offsetof(EssKeyExchPref, Date) == 0x28, "EssKeyExchPref.Date offset");
_Static_assert(offsetof(EssKeyExchPref, pOther) == 0x30, "EssKeyExchPref.pOther offset");
_Static_assert(sizeof(EssMlData) == 0x50, "EssMlData size");
_Static_assert(offsetof(EssMlData, ExpandTime) == 0x38, "EssMlData.ExpandTime offset");
_Static_assert(offsetof(EssMlData, dwPolicyChoice) == 0x40, "EssMlData.dwPolicyChoice offset");
_Static_assert(sizeof(EssMlHistory) == 0x10, "EssMlHistory size");
_Static_assert(sizeof(EssReceipt) == 0x30, "EssReceipt size");
_Static_assert(sizeof(EssReceiptRequest) == 0x30, "EssReceiptRequest size");
_Static_assert(offsetof(EssReceiptRequest, cReceiptsFrom) == 0x14, "EssReceiptRequest.cReceiptsFrom offset");
_Static_assert(offsetof(EssReceiptRequest, rgReceiptsTo) == 0x28, "EssReceiptRequest.rgReceiptsTo offset");
_Static_assert(sizeof(EssSecurityCategory) == 0x18, "EssSecurityCategory size");
_Static_assert(sizeof(EssSecurityLabel) == 0x28, "EssSecurityLabel size");
_Static_assert(offsetof(EssSecurityLabel, rgCategories) == 0x20, "EssSecurityLabel.rgCategories offset");

typedef BOOL (WINAPI *fn_ess_encode_ex)(
    DWORD, LPCSTR, const void *, DWORD, const void *, void *, DWORD *);
typedef BOOL (WINAPI *fn_ess_decode_ex)(
    DWORD, LPCSTR, const BYTE *, DWORD, DWORD, const void *, void *, DWORD *);

static unsigned g_alloc_calls = 0;
static unsigned g_free_calls = 0;

static void *WINAPI test_alloc(size_t cb) {
    g_alloc_calls++;
    return malloc(cb ? cb : 1);
}

static void WINAPI test_free(void *p) {
    g_free_calls++;
    free(p);
}

static FILETIME make_utc_ft(WORD year, WORD month, WORD day, WORD hour, WORD min, WORD sec) {
    SYSTEMTIME st;
    FILETIME ft;
    memset(&st, 0, sizeof(st));
    memset(&ft, 0, sizeof(ft));
    st.wYear = year;
    st.wMonth = month;
    st.wDay = day;
    st.wHour = hour;
    st.wMinute = min;
    st.wSecond = sec;
    (void)SystemTimeToFileTime(&st, &ft);
    return ft;
}

int main(void) {
    HMODULE mod = LoadLibraryA("inetcomm.dll");
    CHECK(mod != NULL);

    GET(mod, fn_ess_decode_ex, EssContentHintDecodeEx);
    GET(mod, fn_ess_encode_ex, EssContentHintEncodeEx);
    GET(mod, fn_ess_decode_ex, EssKeyExchPreferenceDecodeEx);
    GET(mod, fn_ess_encode_ex, EssKeyExchPreferenceEncodeEx);
    GET(mod, fn_ess_decode_ex, EssMLHistoryDecodeEx);
    GET(mod, fn_ess_encode_ex, EssMLHistoryEncodeEx);
    GET(mod, fn_ess_decode_ex, EssReceiptDecodeEx);
    GET(mod, fn_ess_encode_ex, EssReceiptEncodeEx);
    GET(mod, fn_ess_decode_ex, EssReceiptRequestDecodeEx);
    GET(mod, fn_ess_encode_ex, EssReceiptRequestEncodeEx);
    GET(mod, fn_ess_decode_ex, EssSecurityLabelDecodeEx);
    GET(mod, fn_ess_encode_ex, EssSecurityLabelEncodeEx);

    EssAllocPara para;
    para.cbSize = (DWORD)sizeof(para);
    para._pad = 0;
    para.pfnAlloc = test_alloc;
    para.pfnFree = test_free;

    // 1. EssContentHintEncodeEx / EssContentHintDecodeEx
    {
        WCHAR desc[] = L"Signed S/MIME \x00E9";
        char oid[] = "1.2.840.113549.1.7.2";
        EssContentHints in_hint = { desc, oid };
        DWORD cb = 0;
        CHECK(pEssContentHintEncodeEx(ESS_X509_ASN_ENCODING, NULL, &in_hint, 0, NULL, NULL, &cb));
        CHECK(cb > 10);

        BYTE tiny[4];
        DWORD tiny_cb = sizeof(tiny);
        CHECK(!pEssContentHintEncodeEx(ESS_X509_ASN_ENCODING, NULL, &in_hint, 0, NULL, tiny, &tiny_cb));
        CHECK(GetLastError() == ESS_ERR_MORE_DATA);
        CHECK(tiny_cb == cb);

        BYTE der[128];
        DWORD der_cb = sizeof(der);
        CHECK(pEssContentHintEncodeEx(ESS_X509_ASN_ENCODING, NULL, &in_hint, 0, NULL, der, &der_cb));
        CHECK(der_cb == cb && der[0] == 0x30);

        EssContentHints *out_hint = NULL;
        DWORD out_cb = 0;
        CHECK(pEssContentHintDecodeEx(
            ESS_X509_ASN_ENCODING, NULL, der, der_cb, ESS_DECODE_ALLOC_FLAG, NULL, &out_hint, &out_cb));
        CHECK(out_hint != NULL && out_cb >= sizeof(EssContentHints));
        CHECK(out_hint->pwszContentDescription != NULL && wcscmp(out_hint->pwszContentDescription, desc) == 0);
        CHECK(out_hint->pszContentType != NULL && strcmp(out_hint->pszContentType, oid) == 0);
        LocalFree(out_hint);

        // Optional description omitted
        EssContentHints min_hint = { NULL, oid };
        BYTE *enc_buf = NULL;
        DWORD enc_cb = 0;
        CHECK(pEssContentHintEncodeEx(
            ESS_X509_ASN_ENCODING, NULL, &min_hint, ESS_ENCODE_ALLOC_FLAG, NULL, &enc_buf, &enc_cb));
        CHECK(enc_buf != NULL && enc_cb > 4);

        EssContentHints *min_out = NULL;
        DWORD min_out_cb = 0;
        CHECK(pEssContentHintDecodeEx(
            ESS_X509_ASN_ENCODING, NULL, enc_buf, enc_cb, ESS_DECODE_ALLOC_FLAG, NULL, &min_out, &min_out_cb));
        CHECK(min_out != NULL && min_out->pwszContentDescription == NULL);
        CHECK(strcmp(min_out->pszContentType, oid) == 0);
        LocalFree(min_out);
        LocalFree(enc_buf);

        // Invalid OID clears ALLOC output
        char bad_oid[] = "9.99";
        EssContentHints bad_hint = { NULL, bad_oid };
        BYTE *bad_ptr = (BYTE *)(uintptr_t)0xdeadbeefULL;
        DWORD bad_cb = 77;
        CHECK(!pEssContentHintEncodeEx(
            ESS_X509_ASN_ENCODING, NULL, &bad_hint, ESS_ENCODE_ALLOC_FLAG, NULL, &bad_ptr, &bad_cb));
        CHECK(bad_ptr == NULL && bad_cb == 0);
    }

    // 2. EssKeyExchPreferenceEncodeEx / EssKeyExchPreferenceDecodeEx (all 3 choices + NOCOPY)
    {
        // Choice 1: IssuerAndSerialNumber
        BYTE issuer[] = { 0x30, 0x00 };
        BYTE serial_le[] = { 0x80, 0x00 }; // +128 LE -> DER 02 02 00 80
        EssKeyExchPref c1;
        memset(&c1, 0, sizeof(c1));
        c1.dwChoice = 1;
        c1.Blob.cbData = sizeof(issuer);
        c1.Blob.pbData = issuer;
        c1.SerialNumber.cbData = sizeof(serial_le);
        c1.SerialNumber.pbData = serial_le;

        BYTE *der1 = NULL;
        DWORD der1_cb = 0;
        CHECK(pEssKeyExchPreferenceEncodeEx(
            ESS_X509_ASN_ENCODING, NULL, &c1, ESS_ENCODE_ALLOC_FLAG, NULL, &der1, &der1_cb));
        static const BYTE expect1[] = { 0xA0, 0x06, 0x30, 0x00, 0x02, 0x02, 0x00, 0x80 };
        CHECK(der1_cb == sizeof(expect1) && memcmp(der1, expect1, sizeof(expect1)) == 0);

        EssKeyExchPref *dec1 = NULL;
        DWORD dec1_cb = 0;
        CHECK(pEssKeyExchPreferenceDecodeEx(
            ESS_X509_ASN_ENCODING, NULL, der1, der1_cb,
            ESS_DECODE_ALLOC_FLAG | ESS_DECODE_NOCOPY_FLAG, NULL, &dec1, &dec1_cb));
        CHECK(dec1->dwChoice == 1);
        CHECK(dec1->Blob.cbData == 2 && dec1->Blob.pbData == der1 + 2);
        CHECK(dec1->SerialNumber.cbData == 2 && memcmp(dec1->SerialNumber.pbData, serial_le, 2) == 0);
        LocalFree(dec1);
        LocalFree(der1);

        // Choice 2: RecipientKeyIdentifier with Date + OtherKeyAttribute
        BYTE skid[] = { 0xAA, 0xBB, 0xCC, 0xDD };
        char other_oid[] = "1.2.840.113549.1.9.16.2.11";
        BYTE other_val[] = { 0x05, 0x00 };
        EssOtherKeyAttr other;
        memset(&other, 0, sizeof(other));
        other.pszKeyAttrId = other_oid;
        other.KeyAttr.cbData = sizeof(other_val);
        other.KeyAttr.pbData = other_val;

        FILETIME ft2 = make_utc_ft(2026, 6, 15, 12, 30, 45);
        EssKeyExchPref c2;
        memset(&c2, 0, sizeof(c2));
        c2.dwChoice = 2;
        c2.Blob.cbData = sizeof(skid);
        c2.Blob.pbData = skid;
        c2.Date = ft2;
        c2.pOther = &other;

        BYTE *der2 = NULL;
        DWORD der2_cb = 0;
        CHECK(pEssKeyExchPreferenceEncodeEx(
            ESS_X509_ASN_ENCODING, NULL, &c2, ESS_ENCODE_ALLOC_FLAG, NULL, &der2, &der2_cb));
        CHECK(der2 != NULL && der2[0] == 0xA1);

        EssKeyExchPref *dec2 = NULL;
        DWORD dec2_cb = 0;
        CHECK(pEssKeyExchPreferenceDecodeEx(
            ESS_X509_ASN_ENCODING, NULL, der2, der2_cb, ESS_DECODE_ALLOC_FLAG, NULL, &dec2, &dec2_cb));
        CHECK(dec2->dwChoice == 2);
        CHECK(dec2->Blob.cbData == sizeof(skid) && memcmp(dec2->Blob.pbData, skid, sizeof(skid)) == 0);
        CHECK(dec2->Date.dwLowDateTime == ft2.dwLowDateTime && dec2->Date.dwHighDateTime == ft2.dwHighDateTime);
        CHECK(dec2->pOther != NULL && strcmp(dec2->pOther->pszKeyAttrId, other_oid) == 0);
        CHECK(dec2->pOther->KeyAttr.cbData == 2 && memcmp(dec2->pOther->KeyAttr.pbData, other_val, 2) == 0);
        LocalFree(dec2);
        LocalFree(der2);

        // Choice 3: SubjectAltKeyId
        BYTE alt_skid[] = { 0x11, 0x22, 0x33 };
        EssKeyExchPref c3;
        memset(&c3, 0, sizeof(c3));
        c3.dwChoice = 3;
        c3.Blob.cbData = sizeof(alt_skid);
        c3.Blob.pbData = alt_skid;

        BYTE der3[16];
        DWORD der3_cb = sizeof(der3);
        CHECK(pEssKeyExchPreferenceEncodeEx(
            ESS_X509_ASN_ENCODING, NULL, &c3, 0, NULL, der3, &der3_cb));
        static const BYTE expect3[] = { 0x82, 0x03, 0x11, 0x22, 0x33 };
        CHECK(der3_cb == sizeof(expect3) && memcmp(der3, expect3, sizeof(expect3)) == 0);

        EssKeyExchPref *dec3 = NULL;
        DWORD dec3_cb = 0;
        CHECK(pEssKeyExchPreferenceDecodeEx(
            ESS_X509_ASN_ENCODING, NULL, der3, der3_cb, ESS_DECODE_ALLOC_FLAG, NULL, &dec3, &dec3_cb));
        CHECK(dec3->dwChoice == 3 && dec3->Blob.cbData == 3 && memcmp(dec3->Blob.pbData, alt_skid, 3) == 0);
        LocalFree(dec3);

        // Invalid choice rejected
        EssKeyExchPref cbad;
        memset(&cbad, 0, sizeof(cbad));
        cbad.dwChoice = 99;
        DWORD bad_cb = sizeof(der3);
        CHECK(!pEssKeyExchPreferenceEncodeEx(ESS_X509_ASN_ENCODING, NULL, &cbad, 0, NULL, der3, &bad_cb));
    }

    // 3. EssMLHistoryEncodeEx / EssMLHistoryDecodeEx (multi-entry + policies)
    {
        BYTE issuer[] = { 0x30, 0x00 };
        BYTE serial[] = { 0x09, 0x01 };
        BYTE skid[] = { 0xDE, 0xAD, 0xBE, 0xEF };
        BYTE gn1[] = { 0x30, 0x04, 0x81, 0x02, 'a', 'b' };
        BYTE gn2[] = { 0x30, 0x04, 0x81, 0x02, 'c', 'd' };
        EssBlob names[2] = {
            { sizeof(gn1), 0, gn1 },
            { sizeof(gn2), 0, gn2 }
        };
        FILETIME ft1 = make_utc_ft(2025, 1, 2, 3, 4, 5);
        FILETIME ft2 = make_utc_ft(2026, 7, 8, 9, 10, 11);

        EssMlData entries[2];
        memset(entries, 0, sizeof(entries));
        entries[0].dwChoice = 1;
        entries[0].SerialNumber.cbData = sizeof(serial);
        entries[0].SerialNumber.pbData = serial;
        entries[0].Issuer.cbData = sizeof(issuer);
        entries[0].Issuer.pbData = issuer;
        entries[0].ExpandTime = ft1;
        entries[0].dwPolicyChoice = 1; // none

        entries[1].dwChoice = 2;
        entries[1].SubjectKeyId.cbData = sizeof(skid);
        entries[1].SubjectKeyId.pbData = skid;
        entries[1].ExpandTime = ft2;
        entries[1].dwPolicyChoice = 3; // inAdditionTo
        entries[1].cNames = 2;
        entries[1].rgNames = names;

        EssMlHistory hist = { 2, 0, entries };
        BYTE *der = NULL;
        DWORD der_cb = 0;
        CHECK(pEssMLHistoryEncodeEx(
            ESS_X509_ASN_ENCODING, NULL, &hist, ESS_ENCODE_ALLOC_FLAG, NULL, &der, &der_cb));
        CHECK(der != NULL && der[0] == 0x30);

        EssMlHistory *dec = NULL;
        DWORD dec_cb = 0;
        CHECK(pEssMLHistoryDecodeEx(
            ESS_X509_ASN_ENCODING, NULL, der, der_cb, ESS_DECODE_ALLOC_FLAG, NULL, &dec, &dec_cb));
        CHECK(dec->cMLData == 2 && dec->rgMLData != NULL);
        CHECK(dec->rgMLData[0].dwChoice == 1);
        CHECK(dec->rgMLData[0].SerialNumber.cbData == 2 && memcmp(dec->rgMLData[0].SerialNumber.pbData, serial, 2) == 0);
        CHECK(dec->rgMLData[0].ExpandTime.dwLowDateTime == ft1.dwLowDateTime);
        CHECK(dec->rgMLData[0].dwPolicyChoice == 1);

        CHECK(dec->rgMLData[1].dwChoice == 2);
        CHECK(dec->rgMLData[1].SubjectKeyId.cbData == 4 && memcmp(dec->rgMLData[1].SubjectKeyId.pbData, skid, 4) == 0);
        CHECK(dec->rgMLData[1].ExpandTime.dwHighDateTime == ft2.dwHighDateTime);
        CHECK(dec->rgMLData[1].dwPolicyChoice == 3 && dec->rgMLData[1].cNames == 2);
        CHECK(dec->rgMLData[1].rgNames[1].cbData == sizeof(gn2));
        CHECK(memcmp(dec->rgMLData[1].rgNames[1].pbData, gn2, sizeof(gn2)) == 0);

        LocalFree(dec);
        LocalFree(der);
    }

    // 4. EssReceiptEncodeEx / EssReceiptDecodeEx (+ custom CRYPT_ENCODE_PARA/CRYPT_DECODE_PARA + NOCOPY)
    {
        char oid[] = "1.2.840.113549.1.7.1";
        BYTE cid[] = { 1, 2, 3, 4 };
        BYTE sig[] = { 0x99, 0x88, 0x77, 0x66, 0x55 };
        EssReceipt in_rcpt;
        memset(&in_rcpt, 0, sizeof(in_rcpt));
        in_rcpt.Version = 1;
        in_rcpt.pszContentType = oid;
        in_rcpt.SignedContentIdentifier.cbData = sizeof(cid);
        in_rcpt.SignedContentIdentifier.pbData = cid;
        in_rcpt.OriginatorSignatureValue.cbData = sizeof(sig);
        in_rcpt.OriginatorSignatureValue.pbData = sig;

        unsigned before_alloc = g_alloc_calls;
        BYTE *der = NULL;
        DWORD der_cb = 0;
        CHECK(pEssReceiptEncodeEx(
            ESS_X509_ASN_ENCODING, NULL, &in_rcpt, ESS_ENCODE_ALLOC_FLAG, &para, &der, &der_cb));
        CHECK(der != NULL && g_alloc_calls == before_alloc + 1);

        EssReceipt *dec = NULL;
        DWORD dec_cb = 0;
        CHECK(pEssReceiptDecodeEx(
            ESS_X509_ASN_ENCODING, NULL, der, der_cb,
            ESS_DECODE_ALLOC_FLAG | ESS_DECODE_NOCOPY_FLAG, &para, &dec, &dec_cb));
        CHECK(dec != NULL && g_alloc_calls == before_alloc + 2);
        CHECK(dec->Version == 1 && strcmp(dec->pszContentType, oid) == 0);
        CHECK(dec->SignedContentIdentifier.cbData == sizeof(cid));
        CHECK(memcmp(dec->SignedContentIdentifier.pbData, cid, sizeof(cid)) == 0);
        // SignedContentIdentifier is copied; OriginatorSignatureValue borrows from der under NOCOPY
        CHECK(dec->SignedContentIdentifier.pbData < der || dec->SignedContentIdentifier.pbData >= der + der_cb);
        CHECK(dec->OriginatorSignatureValue.cbData == sizeof(sig));
        CHECK(dec->OriginatorSignatureValue.pbData >= der && dec->OriginatorSignatureValue.pbData < der + der_cb);
        CHECK(memcmp(dec->OriginatorSignatureValue.pbData, sig, sizeof(sig)) == 0);

        test_free(dec);
        test_free(der);
        CHECK(g_free_calls == 2);
    }

    // 5. EssReceiptRequestEncodeEx / EssReceiptRequestDecodeEx (both receiptsFrom choices)
    {
        BYTE cid[] = { 0x10, 0x20, 0x30 };
        BYTE to_gn[] = { 0x30, 0x05, 0x81, 0x03, 'a', '@', 'b' };
        BYTE from_gn[] = { 0x30, 0x05, 0x81, 0x03, 'x', '@', 'y' };
        EssBlob to_arr[1] = { { sizeof(to_gn), 0, to_gn } };
        EssBlob from_arr[1] = { { sizeof(from_gn), 0, from_gn } };

        EssReceiptRequest req1;
        memset(&req1, 0, sizeof(req1));
        req1.SignedContentIdentifier.cbData = sizeof(cid);
        req1.SignedContentIdentifier.pbData = cid;
        req1.AllOrFirstTier = 1;
        req1.cReceiptsFrom = 0;
        req1.cReceiptsTo = 1;
        req1.rgReceiptsTo = to_arr;

        BYTE *d1 = NULL;
        DWORD d1_cb = 0;
        CHECK(pEssReceiptRequestEncodeEx(
            ESS_X509_ASN_ENCODING, NULL, &req1, ESS_ENCODE_ALLOC_FLAG, NULL, &d1, &d1_cb));
        EssReceiptRequest *o1 = NULL;
        DWORD o1_cb = 0;
        CHECK(pEssReceiptRequestDecodeEx(
            ESS_X509_ASN_ENCODING, NULL, d1, d1_cb, ESS_DECODE_ALLOC_FLAG, NULL, &o1, &o1_cb));
        CHECK(o1->AllOrFirstTier == 1 && o1->cReceiptsFrom == 0 && o1->cReceiptsTo == 1);
        CHECK(o1->rgReceiptsTo[0].cbData == sizeof(to_gn) && memcmp(o1->rgReceiptsTo[0].pbData, to_gn, sizeof(to_gn)) == 0);
        LocalFree(o1);
        LocalFree(d1);

        EssReceiptRequest req2 = req1;
        req2.AllOrFirstTier = 0;
        req2.cReceiptsFrom = 1;
        req2.rgReceiptsFrom = from_arr;

        BYTE *d2 = NULL;
        DWORD d2_cb = 0;
        CHECK(pEssReceiptRequestEncodeEx(
            ESS_X509_ASN_ENCODING, NULL, &req2, ESS_ENCODE_ALLOC_FLAG, NULL, &d2, &d2_cb));
        EssReceiptRequest *o2 = NULL;
        DWORD o2_cb = 0;
        CHECK(pEssReceiptRequestDecodeEx(
            ESS_X509_ASN_ENCODING, NULL, d2, d2_cb, ESS_DECODE_ALLOC_FLAG, NULL, &o2, &o2_cb));
        CHECK(o2->cReceiptsFrom == 1 && o2->rgReceiptsFrom[0].cbData == sizeof(from_gn));
        CHECK(memcmp(o2->rgReceiptsFrom[0].pbData, from_gn, sizeof(from_gn)) == 0);
        LocalFree(o2);
        LocalFree(d2);
    }

    // 6. EssSecurityLabelEncodeEx / EssSecurityLabelDecodeEx (UTF-8 + DER SET OF sort + PrintableString)
    {
        char pol_oid[] = "1.2.840.113549.1.9.16.7.1";
        WCHAR mark[] = L"SECRET \x00A7 4";
        char oid_b[] = "1.2.3.5";
        char oid_a[] = "1.2.3.4";
        BYTE val_b[] = { 0x04, 0x02, 'B', 'B' };
        BYTE val_a[] = { 0x04, 0x02, 'A', 'A' };
        EssSecurityCategory cats[2] = {
            { oid_b, { sizeof(val_b), 0, val_b } },
            { oid_a, { sizeof(val_a), 0, val_a } }
        };
        EssSecurityLabel lbl;
        memset(&lbl, 0, sizeof(lbl));
        lbl.pszObjId = pol_oid;
        lbl.fHasClassification = TRUE;
        lbl.dwClassification = 4;
        lbl.pwszPrivacyMark = mark;
        lbl.cCategories = 2;
        lbl.rgCategories = cats;

        BYTE *der = NULL;
        DWORD der_cb = 0;
        CHECK(pEssSecurityLabelEncodeEx(
            ESS_X509_ASN_ENCODING, NULL, &lbl, ESS_ENCODE_ALLOC_FLAG, NULL, &der, &der_cb));
        CHECK(der != NULL && der[0] == 0x31);

        EssSecurityLabel *dec = NULL;
        DWORD dec_cb = 0;
        CHECK(pEssSecurityLabelDecodeEx(
            ESS_X509_ASN_ENCODING, NULL, der, der_cb, ESS_DECODE_ALLOC_FLAG, NULL, &dec, &dec_cb));
        CHECK(strcmp(dec->pszObjId, pol_oid) == 0);
        CHECK(dec->fHasClassification == TRUE && dec->dwClassification == 4);
        CHECK(dec->pwszPrivacyMark != NULL && wcscmp(dec->pwszPrivacyMark, mark) == 0);
        CHECK(dec->cCategories == 2);
        // Canonical DER SET OF sort orders 1.2.3.4 before 1.2.3.5
        CHECK(strcmp(dec->rgCategories[0].pszObjId, oid_a) == 0);
        CHECK(dec->rgCategories[0].Value.cbData == 4 && memcmp(dec->rgCategories[0].Value.pbData, val_a, 4) == 0);
        CHECK(strcmp(dec->rgCategories[1].pszObjId, oid_b) == 0);
        CHECK(dec->rgCategories[1].Value.cbData == 4 && memcmp(dec->rgCategories[1].Value.pbData, val_b, 4) == 0);
        LocalFree(dec);
        LocalFree(der);

        // PrintableString (0x13) privacy-mark + out-of-order SET elements
        static const BYTE pmark_set[] = {
            0x31, 0x0D,
            0x13, 0x06, 'P', 'R', 'I', 'V', ' ', '1',
            0x06, 0x03, 0x2A, 0x03, 0x04 // 1.2.3.4
        };
        EssSecurityLabel *dec2 = NULL;
        DWORD dec2_cb = 0;
        CHECK(pEssSecurityLabelDecodeEx(
            ESS_X509_ASN_ENCODING, NULL, pmark_set, sizeof(pmark_set),
            ESS_DECODE_ALLOC_FLAG, NULL, &dec2, &dec2_cb));
        CHECK(strcmp(dec2->pszObjId, "1.2.3.4") == 0);
        CHECK(dec2->fHasClassification == FALSE);
        CHECK(dec2->pwszPrivacyMark != NULL && wcscmp(dec2->pwszPrivacyMark, L"PRIV 1") == 0);
        LocalFree(dec2);
    }

    // 7. Decode error paths (EOD, BADTAG, ERROR_MORE_DATA, bad pfnAlloc)
    {
        static const BYTE trunc_der[] = { 0x30, 0x10, 0x02 };
        void *outp = (void *)(uintptr_t)0x1234ULL;
        DWORD outcb = 99;
        CHECK(!pEssReceiptDecodeEx(
            ESS_X509_ASN_ENCODING, NULL, trunc_der, sizeof(trunc_der),
            ESS_DECODE_ALLOC_FLAG, NULL, &outp, &outcb));
        CHECK(outp == NULL && outcb == 0 && GetLastError() == ESS_CRYPT_E_ASN1_EOD);

        static const BYTE bad_tag[] = { 0x30, 0x00 };
        DWORD cb2 = 0;
        CHECK(!pEssSecurityLabelDecodeEx(
            ESS_X509_ASN_ENCODING, NULL, bad_tag, sizeof(bad_tag), 0, NULL, NULL, &cb2));
        CHECK(GetLastError() == ESS_CRYPT_E_ASN1_BADTAG);

        static const BYTE alt_ok[] = { 0x82, 0x02, 0xAA, 0xBB };
        BYTE small_struct[8];
        DWORD small_cb = sizeof(small_struct);
        CHECK(!pEssKeyExchPreferenceDecodeEx(
            ESS_X509_ASN_ENCODING, NULL, alt_ok, sizeof(alt_ok), 0, NULL, small_struct, &small_cb));
        CHECK(GetLastError() == ESS_ERR_MORE_DATA && small_cb >= sizeof(EssKeyExchPref));

        EssAllocPara bad_para;
        bad_para.cbSize = (DWORD)sizeof(bad_para);
        bad_para._pad = 0;
        bad_para.pfnAlloc = (void *(WINAPI *)(size_t))(uintptr_t)0x1234ULL;
        bad_para.pfnFree = NULL;
        void *p3 = (void *)(uintptr_t)0x5678ULL;
        DWORD cb3 = 44;
        CHECK(!pEssKeyExchPreferenceDecodeEx(
            ESS_X509_ASN_ENCODING, NULL, alt_ok, sizeof(alt_ok),
            ESS_DECODE_ALLOC_FLAG, &bad_para, &p3, &cb3));
        CHECK(p3 == NULL && cb3 == 0 && GetLastError() == ESS_ERR_INVALID_PARAMETER);
    }

    CHECK(FreeLibrary(mod));
    puts("PASS zero_ess65");
    return 0;
}
