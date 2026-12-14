// Win64 guest test for crypt32.dll!CryptMsgCountersign (wincrypt.h / RFC 2985):
// decoded CMSG_SIGNED mutation observed via CryptMsgGetParam (CMSG_SIGNER_UNAUTH_ATTR_PARAM,
// CMSG_SIGNER_INFO_PARAM, CMSG_ENCODED_SIGNER, CMSG_BARE_CONTENT_PARAM, CMSG_ENCODED_MESSAGE),
// verified cryptographically via CryptMsgVerifyCountersignatureEncoded & CryptVerifyMessageSignature,
// including unaligned input, 96B/168B CMSG_SIGNER_ENCODE_INFO, CryptMsgDuplicate, multi-signer
// targeting, bare & detached messages, error paths, and concurrent race / stale-snapshot safety.
#undef _WIN32_WINNT
#include "check.h"
#include <wincrypt.h>

#define G_E_INVALIDARG                  0x80070057u
#define G_CRYPT_E_MSG_ERROR             0x80091001u
#define G_CRYPT_E_INVALID_MSG_TYPE      0x80091004u
#define G_CRYPT_E_SIGNER_NOT_FOUND      0x8009100Eu
#define G_CRYPT_E_NOT_FOUND             0x80092004u

#define G_CMSG_DATA                     1u
#define G_CMSG_SIGNED                   2u
#define G_CMSG_BARE_CONTENT_PARAM       3u
#define G_CMSG_SIGNER_INFO_PARAM        6u
#define G_CMSG_SIGNER_UNAUTH_ATTR_PARAM 10u
#define G_CMSG_ENCODED_SIGNER           28u
#define G_CMSG_ENCODED_MESSAGE          29u
#define G_CMSG_DETACHED_FLAG            0x00000004u

static const char G_OID_SHA256[] = "2.16.840.1.101.3.4.2.1";
static const char G_OID_CONTENT_TYPE[] = "1.2.840.113549.1.9.3";
static const char G_OID_SIGNING_TIME[] = "1.2.840.113549.1.9.5";
static const char G_OID_COUNTERSIGN[] = "1.2.840.113549.1.9.6";

typedef struct {
    DWORD cbSize;
    PCERT_INFO pCertInfo;
    HCRYPTPROV hCryptProv;
    DWORD dwKeySpec;
    CRYPT_ALGORITHM_IDENTIFIER HashAlgorithm;
    void *pvHashAuxInfo;
    DWORD cAuthAttr;
    PCRYPT_ATTRIBUTE rgAuthAttr;
    DWORD cUnauthAttr;
    PCRYPT_ATTRIBUTE rgUnauthAttr;
} G_CMSG_SIGNER_ENCODE_INFO_96;

typedef struct {
    DWORD cbSize;
    DWORD cSigners;
    const G_CMSG_SIGNER_ENCODE_INFO_96 *rgSigners;
    DWORD cCertEncoded;
    const CERT_BLOB *rgCertEncoded;
    DWORD cCrlEncoded;
    const CRL_BLOB *rgCrlEncoded;
} G_CMSG_SIGNED_ENCODE_INFO_48;

typedef struct {
    DWORD dwVersion;
    CERT_NAME_BLOB Issuer;
    CRYPT_INTEGER_BLOB SerialNumber;
    CRYPT_ALGORITHM_IDENTIFIER HashAlgorithm;
    CRYPT_ALGORITHM_IDENTIFIER HashEncryptionAlgorithm;
    CRYPT_DATA_BLOB EncryptedHash;
    CRYPT_ATTRIBUTES AuthAttrs;
    CRYPT_ATTRIBUTES UnauthAttrs;
} G_CMSG_SIGNER_INFO;

_Static_assert(sizeof(G_CMSG_SIGNER_ENCODE_INFO_96) == 96, "signer encode info 96");
_Static_assert(sizeof(G_CMSG_SIGNED_ENCODE_INFO_48) == 48, "signed encode info 48");
_Static_assert(sizeof(G_CMSG_SIGNER_INFO) == 136, "cmsg signer info 136");

typedef BOOL (WINAPI *fn_CryptMsgCountersign)(HCRYPTMSG, DWORD, DWORD, const void *);
typedef BOOL (WINAPI *fn_CryptMsgVerifyCountersignatureEncoded)(
    HCRYPTPROV, DWORD, PBYTE, DWORD, PBYTE, DWORD, PCERT_INFO);
typedef BOOL (WINAPI *fn_CryptSignMessage)(
    const void *, BOOL, DWORD, const BYTE *[], DWORD[], BYTE *, DWORD *);
typedef BOOL (WINAPI *fn_CryptVerifyMessageSignature)(
    const void *, DWORD, const BYTE *, DWORD, BYTE *, DWORD *, PCCERT_CONTEXT *);
typedef BOOL (WINAPI *fn_CryptMsgSignCTL)(
    DWORD, const BYTE *, DWORD, const void *, DWORD, BYTE *, DWORD *);
typedef HCRYPTMSG (WINAPI *fn_CryptMsgOpenToDecode)(
    DWORD, DWORD, DWORD, HCRYPTPROV, PCERT_INFO, void *);
typedef HCRYPTMSG (WINAPI *fn_CryptMsgOpenToEncode)(
    DWORD, DWORD, DWORD, const void *, LPSTR, void *);
typedef BOOL (WINAPI *fn_CryptMsgUpdate)(HCRYPTMSG, const BYTE *, DWORD, BOOL);
typedef BOOL (WINAPI *fn_CryptMsgGetParam)(HCRYPTMSG, DWORD, DWORD, void *, DWORD *);
typedef HCRYPTMSG (WINAPI *fn_CryptMsgDuplicate)(HCRYPTMSG);
typedef BOOL (WINAPI *fn_CryptMsgGetAndVerifySigner)(
    HCRYPTMSG, DWORD, HCERTSTORE *, DWORD, PCCERT_CONTEXT *, DWORD *);
typedef BOOL (WINAPI *fn_CryptMsgClose)(HCRYPTMSG);
typedef PCCERT_CONTEXT (WINAPI *fn_CertCreateSelfSignCertificate)(
    HCRYPTPROV, PCERT_NAME_BLOB, DWORD, void *, void *, void *, void *, void *);
typedef BOOL (WINAPI *fn_CertFreeCertificateContext)(PCCERT_CONTEXT);
typedef BOOL (WINAPI *fn_CryptAcquireCertificatePrivateKey)(
    PCCERT_CONTEXT, DWORD, void *, HCRYPTPROV *, DWORD *, BOOL *);
typedef BOOL (WINAPI *fn_CryptReleaseContext)(HCRYPTPROV, DWORD);

#define GET(mod, ty, name) ty p##name = (ty)(void *)GetProcAddress((mod), #name); CHECK(p##name)

typedef struct {
    fn_CryptMsgCountersign fn;
    HANDLE start_ev;
    HCRYPTMSG hmsg;
    G_CMSG_SIGNER_ENCODE_INFO_96 cs;
    BOOL ok;
    DWORD err;
} RaceTask;

static DWORD WINAPI race_worker(LPVOID arg) {
    RaceTask *task = (RaceTask *)arg;
    if (WaitForSingleObject(task->start_ev, 5000) != WAIT_OBJECT_0) {
        task->ok = FALSE;
        task->err = ERROR_TIMEOUT;
        return 1;
    }
    task->ok = task->fn(task->hmsg, 0, 1, &task->cs);
    task->err = task->ok ? 0 : GetLastError();
    return 0;
}

int main(void) {
    HMODULE crypt32 = LoadLibraryW(L"crypt32.dll");
    HMODULE advapi32 = LoadLibraryW(L"advapi32.dll");
    CHECK(crypt32 && advapi32 && is_port_builtin(crypt32) && is_port_builtin(advapi32));

    GET(crypt32, fn_CryptMsgCountersign, CryptMsgCountersign);
    GET(crypt32, fn_CryptMsgVerifyCountersignatureEncoded, CryptMsgVerifyCountersignatureEncoded);
    GET(crypt32, fn_CryptSignMessage, CryptSignMessage);
    GET(crypt32, fn_CryptVerifyMessageSignature, CryptVerifyMessageSignature);
    GET(crypt32, fn_CryptMsgSignCTL, CryptMsgSignCTL);
    GET(crypt32, fn_CryptMsgOpenToDecode, CryptMsgOpenToDecode);
    GET(crypt32, fn_CryptMsgOpenToEncode, CryptMsgOpenToEncode);
    GET(crypt32, fn_CryptMsgUpdate, CryptMsgUpdate);
    GET(crypt32, fn_CryptMsgGetParam, CryptMsgGetParam);
    GET(crypt32, fn_CryptMsgDuplicate, CryptMsgDuplicate);
    GET(crypt32, fn_CryptMsgGetAndVerifySigner, CryptMsgGetAndVerifySigner);
    GET(crypt32, fn_CryptMsgClose, CryptMsgClose);
    GET(crypt32, fn_CertCreateSelfSignCertificate, CertCreateSelfSignCertificate);
    GET(crypt32, fn_CertFreeCertificateContext, CertFreeCertificateContext);
    GET(crypt32, fn_CryptAcquireCertificatePrivateKey, CryptAcquireCertificatePrivateKey);
    GET(advapi32, fn_CryptReleaseContext, CryptReleaseContext);

    const DWORD enc = X509_ASN_ENCODING | PKCS_7_ASN_ENCODING;
    BYTE subj_der[] = {0x30, 0x00};
    CERT_NAME_BLOB subj = {sizeof(subj_der), subj_der};

    PCCERT_CONTEXT signer = pCertCreateSelfSignCertificate(0, &subj, 0, NULL, NULL, NULL, NULL, NULL);
    PCCERT_CONTEXT cs1_cert = pCertCreateSelfSignCertificate(0, &subj, 0, NULL, NULL, NULL, NULL, NULL);
    PCCERT_CONTEXT cs2_cert = pCertCreateSelfSignCertificate(0, &subj, 0, NULL, NULL, NULL, NULL, NULL);
    CHECK(signer && cs1_cert && cs2_cert);

    HCRYPTPROV signer_prov = 0, cs1_prov = 0, cs2_prov = 0;
    DWORD signer_spec = 0, cs1_spec = 0, cs2_spec = 0;
    BOOL signer_free = FALSE, cs1_free = FALSE, cs2_free = FALSE;
    CHECK(pCryptAcquireCertificatePrivateKey(signer, 0, NULL, &signer_prov, &signer_spec, &signer_free));
    CHECK(pCryptAcquireCertificatePrivateKey(cs1_cert, 0, NULL, &cs1_prov, &cs1_spec, &cs1_free));
    CHECK(pCryptAcquireCertificatePrivateKey(cs2_cert, 0, NULL, &cs2_prov, &cs2_spec, &cs2_free));
    CHECK(signer_prov && cs1_prov && cs2_prov);

    // 1. Sign a CMS message and decode it into HCRYPTMSG.
    PCCERT_CONTEXT msg_certs[] = {signer};
    CRYPT_SIGN_MESSAGE_PARA sp = {0};
    sp.cbSize = sizeof(sp);
    sp.dwMsgEncodingType = enc;
    sp.pSigningCert = signer;
    sp.HashAlgorithm.pszObjId = (LPSTR)G_OID_SHA256;
    sp.cMsgCert = 1;
    sp.rgpMsgCert = msg_certs;

    const BYTE payload[] = "guest-cryptmsgcountersign-payload-2026";
    const BYTE *chunks[] = {payload};
    DWORD chunk_lens[] = {sizeof(payload) - 1};
    BYTE signed_blob[4096];
    DWORD signed_len = sizeof(signed_blob);
    CHECK(pCryptSignMessage(&sp, FALSE, 1, chunks, chunk_lens, signed_blob, &signed_len));

    HCRYPTMSG hmsg = pCryptMsgOpenToDecode(enc, 0, 0, 0, NULL, NULL);
    CHECK(hmsg != NULL);
    CHECK(pCryptMsgUpdate(hmsg, signed_blob, signed_len, TRUE));

    // Pre-countersign: no unauthenticated attributes, baseline encoded signer/bare/message.
    DWORD ua_len = 0;
    CHECK(!pCryptMsgGetParam(hmsg, G_CMSG_SIGNER_UNAUTH_ATTR_PARAM, 0, NULL, &ua_len));
    CHECK(GetLastError() == G_CRYPT_E_NOT_FOUND);

    BYTE orig_si[2048];
    DWORD orig_si_len = sizeof(orig_si);
    CHECK(pCryptMsgGetParam(hmsg, G_CMSG_ENCODED_SIGNER, 0, orig_si, &orig_si_len));
    BYTE orig_bare[4096];
    DWORD orig_bare_len = sizeof(orig_bare);
    CHECK(pCryptMsgGetParam(hmsg, G_CMSG_BARE_CONTENT_PARAM, 0, orig_bare, &orig_bare_len));
    BYTE orig_msg[4096];
    DWORD orig_msg_len = sizeof(orig_msg);
    CHECK(pCryptMsgGetParam(hmsg, G_CMSG_ENCODED_MESSAGE, 0, orig_msg, &orig_msg_len));

    // Countersigner #1 with signingTime auth attr at an unaligned (+1) address.
    BYTE utc_time[] = {
        0x17, 0x0D, '2', '6', '1', '2', '1', '3', '1', '2', '0', '0', '0', '0', 'Z'
    };
    CRYPT_ATTR_BLOB time_blob = {sizeof(utc_time), utc_time};
    CRYPT_ATTRIBUTE cs1_auth = {(LPSTR)G_OID_SIGNING_TIME, 1, &time_blob};
    G_CMSG_SIGNER_ENCODE_INFO_96 cs1 = {0};
    cs1.cbSize = sizeof(cs1);
    cs1.pCertInfo = cs1_cert->pCertInfo;
    cs1.hCryptProv = cs1_prov;
    cs1.dwKeySpec = cs1_spec;
    cs1.HashAlgorithm.pszObjId = (LPSTR)G_OID_SHA256;
    cs1.cAuthAttr = 1;
    cs1.rgAuthAttr = &cs1_auth;

    BYTE cs1_raw[sizeof(cs1) + 2];
    memset(cs1_raw, 0x55, sizeof(cs1_raw));
    memcpy(cs1_raw + 1, &cs1, sizeof(cs1));
    CHECK(pCryptMsgCountersign(hmsg, 0, 1, cs1_raw + 1));
    CHECK(cs1_raw[0] == 0x55 && cs1_raw[sizeof(cs1) + 1] == 0x55);

    // Observe added countersignature via CMSG_SIGNER_UNAUTH_ATTR_PARAM (size, ERROR_MORE_DATA, full).
    ua_len = 0;
    CHECK(pCryptMsgGetParam(hmsg, G_CMSG_SIGNER_UNAUTH_ATTR_PARAM, 0, NULL, &ua_len));
    CHECK(ua_len > sizeof(CRYPT_ATTRIBUTES) && ua_len < 4096);
    BYTE ua_buf[4096];
    DWORD ua_small = ua_len - 1;
    CHECK(!pCryptMsgGetParam(hmsg, G_CMSG_SIGNER_UNAUTH_ATTR_PARAM, 0, ua_buf, &ua_small));
    CHECK(GetLastError() == ERROR_MORE_DATA && ua_small == ua_len);
    CHECK(pCryptMsgGetParam(hmsg, G_CMSG_SIGNER_UNAUTH_ATTR_PARAM, 0, ua_buf, &ua_len));

    const CRYPT_ATTRIBUTES *ua = (const CRYPT_ATTRIBUTES *)ua_buf;
    CHECK(ua->cAttr == 1);
    CHECK(ua->rgAttr[0].pszObjId && strcmp(ua->rgAttr[0].pszObjId, G_OID_COUNTERSIGN) == 0);
    CHECK(ua->rgAttr[0].cValue == 1);
    CHECK(ua->rgAttr[0].rgValue[0].cbData > 64 && ua->rgAttr[0].rgValue[0].pbData != NULL);

    BYTE saved_cs1[2048];
    DWORD saved_cs1_len = ua->rgAttr[0].rgValue[0].cbData;
    CHECK(saved_cs1_len <= sizeof(saved_cs1));
    memcpy(saved_cs1, ua->rgAttr[0].rgValue[0].pbData, saved_cs1_len);

    // Observe via CMSG_SIGNER_INFO_PARAM, CMSG_ENCODED_SIGNER, CMSG_BARE_CONTENT_PARAM, CMSG_ENCODED_MESSAGE.
    BYTE si_struct_buf[4096];
    DWORD si_struct_len = sizeof(si_struct_buf);
    CHECK(pCryptMsgGetParam(hmsg, G_CMSG_SIGNER_INFO_PARAM, 0, si_struct_buf, &si_struct_len));
    const G_CMSG_SIGNER_INFO *si_info = (const G_CMSG_SIGNER_INFO *)si_struct_buf;
    CHECK(si_info->UnauthAttrs.cAttr == 1);
    CHECK(si_info->UnauthAttrs.rgAttr[0].pszObjId &&
          strcmp(si_info->UnauthAttrs.rgAttr[0].pszObjId, G_OID_COUNTERSIGN) == 0);
    CHECK(si_info->UnauthAttrs.rgAttr[0].cValue == 1);
    CHECK(si_info->UnauthAttrs.rgAttr[0].rgValue[0].cbData == saved_cs1_len &&
          memcmp(si_info->UnauthAttrs.rgAttr[0].rgValue[0].pbData, saved_cs1, saved_cs1_len) == 0);

    BYTE upd_si[4096];
    DWORD upd_si_len = sizeof(upd_si);
    CHECK(pCryptMsgGetParam(hmsg, G_CMSG_ENCODED_SIGNER, 0, upd_si, &upd_si_len));
    CHECK(upd_si_len > orig_si_len);

    BYTE upd_bare[8192];
    DWORD upd_bare_len = sizeof(upd_bare);
    CHECK(pCryptMsgGetParam(hmsg, G_CMSG_BARE_CONTENT_PARAM, 0, upd_bare, &upd_bare_len));
    CHECK(upd_bare_len > orig_bare_len);

    BYTE upd_msg[8192];
    DWORD upd_msg_len = sizeof(upd_msg);
    CHECK(pCryptMsgGetParam(hmsg, G_CMSG_ENCODED_MESSAGE, 0, upd_msg, &upd_msg_len));
    CHECK(upd_msg_len > orig_msg_len);

    // Cryptographically verify countersignature against both original and mutated SignerInfo.
    CHECK(pCryptMsgVerifyCountersignatureEncoded(
        0, enc, orig_si, orig_si_len, saved_cs1, saved_cs1_len, cs1_cert->pCertInfo));
    CHECK(pCryptMsgVerifyCountersignatureEncoded(
        0, enc, upd_si, upd_si_len, saved_cs1, saved_cs1_len, cs1_cert->pCertInfo));
    // Wrong countersigner cert and 1-bit tampered countersignature must fail.
    CHECK(!pCryptMsgVerifyCountersignatureEncoded(
        0, enc, upd_si, upd_si_len, saved_cs1, saved_cs1_len, cs2_cert->pCertInfo));
    saved_cs1[saved_cs1_len - 1] ^= 1;
    CHECK(!pCryptMsgVerifyCountersignatureEncoded(
        0, enc, upd_si, upd_si_len, saved_cs1, saved_cs1_len, cs1_cert->pCertInfo));
    saved_cs1[saved_cs1_len - 1] ^= 1;

    // Re-verify mutated CMSG_ENCODED_MESSAGE via CryptVerifyMessageSignature and fresh decode.
    CRYPT_VERIFY_MESSAGE_PARA vp = {0};
    vp.cbSize = sizeof(vp);
    vp.dwMsgAndCertEncodingType = enc;
    BYTE dec_out[128];
    DWORD dec_len = sizeof(dec_out);
    CHECK(pCryptVerifyMessageSignature(&vp, 0, upd_msg, upd_msg_len, dec_out, &dec_len, NULL));
    CHECK(dec_len == sizeof(payload) - 1 && memcmp(dec_out, payload, dec_len) == 0);

    HCRYPTMSG h_redec = pCryptMsgOpenToDecode(enc, 0, 0, 0, NULL, NULL);
    CHECK(h_redec != NULL);
    CHECK(pCryptMsgUpdate(h_redec, upd_msg, upd_msg_len, TRUE));
    CHECK(pCryptMsgGetAndVerifySigner(h_redec, 0, NULL, 0, NULL, NULL));
    ua_len = sizeof(ua_buf);
    CHECK(pCryptMsgGetParam(h_redec, G_CMSG_SIGNER_UNAUTH_ATTR_PARAM, 0, ua_buf, &ua_len));
    CHECK(ua->cAttr == 1 && ua->rgAttr[0].rgValue[0].cbData == saved_cs1_len &&
          memcmp(ua->rgAttr[0].rgValue[0].pbData, saved_cs1, saved_cs1_len) == 0);
    CHECK(pCryptMsgClose(h_redec));

    // 2. Second countersignature via CryptMsgDuplicate using 168-byte CMS extended struct.
    HCRYPTMSG dup = pCryptMsgDuplicate(hmsg);
    CHECK(dup != NULL);
    BYTE cs2_ext[168];
    memset(cs2_ext, 0, sizeof(cs2_ext));
    G_CMSG_SIGNER_ENCODE_INFO_96 cs2 = {0};
    cs2.cbSize = sizeof(cs2_ext);
    cs2.pCertInfo = cs2_cert->pCertInfo;
    cs2.hCryptProv = cs2_prov;
    cs2.dwKeySpec = cs2_spec;
    cs2.HashAlgorithm.pszObjId = (LPSTR)G_OID_SHA256;
    memcpy(cs2_ext, &cs2, sizeof(cs2));
    CHECK(pCryptMsgCountersign(dup, 0, 1, cs2_ext));

    // Both original handle and duplicate observe both countersignatures in order.
    ua_len = sizeof(ua_buf);
    CHECK(pCryptMsgGetParam(hmsg, G_CMSG_SIGNER_UNAUTH_ATTR_PARAM, 0, ua_buf, &ua_len));
    CHECK(ua->cAttr == 2);
    CHECK(strcmp(ua->rgAttr[0].pszObjId, G_OID_COUNTERSIGN) == 0 && ua->rgAttr[0].cValue == 1);
    CHECK(strcmp(ua->rgAttr[1].pszObjId, G_OID_COUNTERSIGN) == 0 && ua->rgAttr[1].cValue == 1);
    CHECK(ua->rgAttr[0].rgValue[0].cbData == saved_cs1_len &&
          memcmp(ua->rgAttr[0].rgValue[0].pbData, saved_cs1, saved_cs1_len) == 0);
    upd_si_len = sizeof(upd_si);
    CHECK(pCryptMsgGetParam(dup, G_CMSG_ENCODED_SIGNER, 0, upd_si, &upd_si_len));
    CHECK(pCryptMsgVerifyCountersignatureEncoded(
        0, enc, upd_si, upd_si_len,
        ua->rgAttr[0].rgValue[0].pbData, ua->rgAttr[0].rgValue[0].cbData, cs1_cert->pCertInfo));
    CHECK(pCryptMsgVerifyCountersignatureEncoded(
        0, enc, upd_si, upd_si_len,
        ua->rgAttr[1].rgValue[0].pbData, ua->rgAttr[1].rgValue[0].cbData, cs2_cert->pCertInfo));
    CHECK(!pCryptMsgVerifyCountersignatureEncoded(
        0, enc, upd_si, upd_si_len,
        ua->rgAttr[1].rgValue[0].pbData, ua->rgAttr[1].rgValue[0].cbData, cs1_cert->pCertInfo));
    CHECK(pCryptMsgClose(dup));

    // 3. Multi-signer message (dwIndex = 1 only), bare CMSG_SIGNED, and detached CMSG_SIGNED.
    G_CMSG_SIGNER_ENCODE_INFO_96 multi_signers[2];
    memset(multi_signers, 0, sizeof(multi_signers));
    multi_signers[0].cbSize = sizeof(multi_signers[0]);
    multi_signers[0].pCertInfo = signer->pCertInfo;
    multi_signers[0].hCryptProv = signer_prov;
    multi_signers[0].dwKeySpec = signer_spec;
    multi_signers[0].HashAlgorithm.pszObjId = (LPSTR)G_OID_SHA256;
    multi_signers[1].cbSize = sizeof(multi_signers[1]);
    multi_signers[1].pCertInfo = cs1_cert->pCertInfo;
    multi_signers[1].hCryptProv = cs1_prov;
    multi_signers[1].dwKeySpec = cs1_spec;
    multi_signers[1].HashAlgorithm.pszObjId = (LPSTR)G_OID_SHA256;

    CERT_BLOB multi_certs[2] = {
        {signer->cbCertEncoded, signer->pbCertEncoded},
        {cs1_cert->cbCertEncoded, cs1_cert->pbCertEncoded},
    };
    G_CMSG_SIGNED_ENCODE_INFO_48 ctl_info = {
        sizeof(ctl_info), 2, multi_signers, 2, multi_certs, 0, NULL
    };
    BYTE ctl_body[] = {0x30, 0x03, 0x02, 0x01, 0x01};
    BYTE ctl_signed[8192];
    DWORD ctl_len = sizeof(ctl_signed);
    CHECK(pCryptMsgSignCTL(enc, ctl_body, sizeof(ctl_body), &ctl_info, 0, ctl_signed, &ctl_len));

    HCRYPTMSG h_multi = pCryptMsgOpenToDecode(enc, 0, 0, 0, NULL, NULL);
    CHECK(h_multi != NULL);
    CHECK(pCryptMsgUpdate(h_multi, ctl_signed, ctl_len, TRUE));
    BYTE s0_before[2048];
    DWORD s0_before_len = sizeof(s0_before);
    CHECK(pCryptMsgGetParam(h_multi, G_CMSG_ENCODED_SIGNER, 0, s0_before, &s0_before_len));
    CHECK(pCryptMsgCountersign(h_multi, 1, 1, cs2_ext));

    // Signer 0 untouched; signer 1 countersigned; signer 2 fails with CRYPT_E_SIGNER_NOT_FOUND.
    BYTE s0_after[2048];
    DWORD s0_after_len = sizeof(s0_after);
    CHECK(pCryptMsgGetParam(h_multi, G_CMSG_ENCODED_SIGNER, 0, s0_after, &s0_after_len));
    CHECK(s0_after_len == s0_before_len && memcmp(s0_after, s0_before, s0_before_len) == 0);
    ua_len = 0;
    CHECK(!pCryptMsgGetParam(h_multi, G_CMSG_SIGNER_UNAUTH_ATTR_PARAM, 0, NULL, &ua_len));
    CHECK(GetLastError() == G_CRYPT_E_NOT_FOUND);

    ua_len = sizeof(ua_buf);
    CHECK(pCryptMsgGetParam(h_multi, G_CMSG_SIGNER_UNAUTH_ATTR_PARAM, 1, ua_buf, &ua_len));
    CHECK(ua->cAttr == 1 && strcmp(ua->rgAttr[0].pszObjId, G_OID_COUNTERSIGN) == 0);
    upd_si_len = sizeof(upd_si);
    CHECK(pCryptMsgGetParam(h_multi, G_CMSG_ENCODED_SIGNER, 1, upd_si, &upd_si_len));
    CHECK(pCryptMsgVerifyCountersignatureEncoded(
        0, enc, upd_si, upd_si_len,
        ua->rgAttr[0].rgValue[0].pbData, ua->rgAttr[0].rgValue[0].cbData, cs2_cert->pCertInfo));
    CHECK(!pCryptMsgCountersign(h_multi, 2, 1, cs2_ext));
    CHECK(GetLastError() == G_CRYPT_E_SIGNER_NOT_FOUND);
    CHECK(pCryptMsgClose(h_multi));

    // Detached CMSG_SIGNED countersign preserves detached content verification.
    BYTE det_blob[4096];
    DWORD det_len = sizeof(det_blob);
    CHECK(pCryptSignMessage(&sp, TRUE, 1, chunks, chunk_lens, det_blob, &det_len));
    HCRYPTMSG h_det = pCryptMsgOpenToDecode(enc, G_CMSG_DETACHED_FLAG, 0, 0, NULL, NULL);
    CHECK(h_det != NULL);
    CHECK(pCryptMsgUpdate(h_det, det_blob, det_len, TRUE));
    CHECK(pCryptMsgUpdate(h_det, payload, sizeof(payload) - 1, TRUE));
    CHECK(pCryptMsgCountersign(h_det, 0, 1, cs2_ext));
    CHECK(pCryptMsgGetAndVerifySigner(h_det, 0, NULL, 0, NULL, NULL));
    ua_len = sizeof(ua_buf);
    CHECK(pCryptMsgGetParam(h_det, G_CMSG_SIGNER_UNAUTH_ATTR_PARAM, 0, ua_buf, &ua_len));
    CHECK(ua->cAttr == 1 && strcmp(ua->rgAttr[0].pszObjId, G_OID_COUNTERSIGN) == 0);
    upd_si_len = sizeof(upd_si);
    CHECK(pCryptMsgGetParam(h_det, G_CMSG_ENCODED_SIGNER, 0, upd_si, &upd_si_len));
    CHECK(pCryptMsgVerifyCountersignatureEncoded(
        0, enc, upd_si, upd_si_len,
        ua->rgAttr[0].rgValue[0].pbData, ua->rgAttr[0].rgValue[0].cbData, cs2_cert->pCertInfo));
    CHECK(pCryptMsgClose(h_det));

    // 4. Negative paths: null/bad args, unfinalized, encode handle, unsupported CMS field,
    //    forbidden contentType auth attr, closed handle.
    CHECK(!pCryptMsgCountersign(NULL, 0, 1, cs2_ext));
    CHECK(GetLastError() == G_E_INVALIDARG);
    CHECK(!pCryptMsgCountersign(hmsg, 0, 0, cs2_ext));
    CHECK(GetLastError() == G_E_INVALIDARG);
    CHECK(!pCryptMsgCountersign(hmsg, 0, 2, cs2_ext));
    CHECK(GetLastError() == G_E_INVALIDARG);
    CHECK(!pCryptMsgCountersign(hmsg, 0, 1, NULL));
    CHECK(GetLastError() == G_E_INVALIDARG);

    HCRYPTMSG h_unfin = pCryptMsgOpenToDecode(enc, 0, 0, 0, NULL, NULL);
    CHECK(h_unfin != NULL);
    CHECK(!pCryptMsgCountersign(h_unfin, 0, 1, cs2_ext));
    CHECK(GetLastError() == G_CRYPT_E_MSG_ERROR);
    CHECK(pCryptMsgClose(h_unfin));

    HCRYPTMSG h_enc = pCryptMsgOpenToEncode(enc, 0, G_CMSG_DATA, NULL, NULL, NULL);
    CHECK(h_enc != NULL);
    CHECK(!pCryptMsgCountersign(h_enc, 0, 1, cs2_ext));
    CHECK(GetLastError() == G_CRYPT_E_INVALID_MSG_TYPE);
    CHECK(pCryptMsgClose(h_enc));

    // Unsupported SignerId.dwIdChoice != 0 in 168B struct must fail without mutating hmsg.
    DWORD bad_choice = 1;
    memcpy(cs2_ext + 96, &bad_choice, sizeof(bad_choice));
    CHECK(!pCryptMsgCountersign(hmsg, 0, 1, cs2_ext));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    bad_choice = 0;
    memcpy(cs2_ext + 96, &bad_choice, sizeof(bad_choice));

    CRYPT_ATTRIBUTE forbidden = {(LPSTR)G_OID_CONTENT_TYPE, 1, &time_blob};
    G_CMSG_SIGNER_ENCODE_INFO_96 cs_bad = cs1;
    cs_bad.cAuthAttr = 1;
    cs_bad.rgAuthAttr = &forbidden;
    CHECK(!pCryptMsgCountersign(hmsg, 0, 1, &cs_bad));
    CHECK(GetLastError() == G_E_INVALIDARG);

    // Failed calls left hmsg's 2 countersignatures intact.
    ua_len = sizeof(ua_buf);
    CHECK(pCryptMsgGetParam(hmsg, G_CMSG_SIGNER_UNAUTH_ATTR_PARAM, 0, ua_buf, &ua_len));
    CHECK(ua->cAttr == 2);

    // Closed handle fails with ERROR_INVALID_HANDLE.
    CHECK(pCryptMsgClose(hmsg));
    CHECK(!pCryptMsgCountersign(hmsg, 0, 1, cs2_ext));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    // 5. Concurrent threads racing CryptMsgCountersign + CryptMsgGetParam on one HCRYPTMSG.
    HCRYPTMSG h_race = pCryptMsgOpenToDecode(enc, 0, 0, 0, NULL, NULL);
    CHECK(h_race != NULL);
    CHECK(pCryptMsgUpdate(h_race, signed_blob, signed_len, TRUE));

    HANDLE start_ev = CreateEventW(NULL, TRUE, FALSE, NULL);
    CHECK(start_ev != NULL);

    RaceTask t1 = {pCryptMsgCountersign, start_ev, h_race, cs1, FALSE, 0};
    t1.cs.cAuthAttr = 0;
    t1.cs.rgAuthAttr = NULL;
    RaceTask t2 = {pCryptMsgCountersign, start_ev, h_race, cs2, FALSE, 0};
    t2.cs.cbSize = sizeof(t2.cs);

    HANDLE th1 = CreateThread(NULL, 0, race_worker, &t1, 0, NULL);
    HANDLE th2 = CreateThread(NULL, 0, race_worker, &t2, 0, NULL);
    CHECK(th1 != NULL && th2 != NULL);
    CHECK(SetEvent(start_ev));

    for (int iter = 0; iter < 8; iter++) {
        BYTE probe[8192];
        DWORD probe_len = sizeof(probe);
        CHECK(pCryptMsgGetParam(h_race, G_CMSG_ENCODED_MESSAGE, 0, probe, &probe_len));
        CHECK(probe_len >= orig_msg_len);
    }

    CHECK(WaitForSingleObject(th1, 10000) == WAIT_OBJECT_0);
    CHECK(WaitForSingleObject(th2, 10000) == WAIT_OBJECT_0);
    CloseHandle(th1);
    CloseHandle(th2);
    CloseHandle(start_ev);

    // Any losing thread must be rejected cleanly as a stale snapshot (CRYPT_E_MSG_ERROR).
    CHECK(t1.ok || t1.err == G_CRYPT_E_MSG_ERROR);
    CHECK(t2.ok || t2.err == G_CRYPT_E_MSG_ERROR);
    DWORD ok_count = (t1.ok ? 1u : 0u) + (t2.ok ? 1u : 0u);
    CHECK(ok_count >= 1);

    ua_len = sizeof(ua_buf);
    CHECK(pCryptMsgGetParam(h_race, G_CMSG_SIGNER_UNAUTH_ATTR_PARAM, 0, ua_buf, &ua_len));
    CHECK(ua->cAttr == ok_count);
    upd_si_len = sizeof(upd_si);
    CHECK(pCryptMsgGetParam(h_race, G_CMSG_ENCODED_SIGNER, 0, upd_si, &upd_si_len));
    for (DWORD k = 0; k < ua->cAttr; k++) {
        CHECK(strcmp(ua->rgAttr[k].pszObjId, G_OID_COUNTERSIGN) == 0 && ua->rgAttr[k].cValue == 1);
        BOOL v1 = pCryptMsgVerifyCountersignatureEncoded(
            0, enc, upd_si, upd_si_len,
            ua->rgAttr[k].rgValue[0].pbData, ua->rgAttr[k].rgValue[0].cbData, cs1_cert->pCertInfo);
        BOOL v2 = pCryptMsgVerifyCountersignatureEncoded(
            0, enc, upd_si, upd_si_len,
            ua->rgAttr[k].rgValue[0].pbData, ua->rgAttr[k].rgValue[0].cbData, cs2_cert->pCertInfo);
        CHECK(v1 || v2);
    }
    upd_msg_len = sizeof(upd_msg);
    CHECK(pCryptMsgGetParam(h_race, G_CMSG_ENCODED_MESSAGE, 0, upd_msg, &upd_msg_len));
    dec_len = sizeof(dec_out);
    CHECK(pCryptVerifyMessageSignature(&vp, 0, upd_msg, upd_msg_len, dec_out, &dec_len, NULL));
    CHECK(dec_len == sizeof(payload) - 1 && memcmp(dec_out, payload, dec_len) == 0);
    CHECK(pCryptMsgClose(h_race));

    if (signer_free)
        CHECK(pCryptReleaseContext(signer_prov, 0));
    if (cs1_free)
        CHECK(pCryptReleaseContext(cs1_prov, 0));
    if (cs2_free)
        CHECK(pCryptReleaseContext(cs2_prov, 0));
    CHECK(pCertFreeCertificateContext(signer));
    CHECK(pCertFreeCertificateContext(cs1_cert));
    CHECK(pCertFreeCertificateContext(cs2_cert));

    puts("PASS zero_countersign");
    return 0;
}
