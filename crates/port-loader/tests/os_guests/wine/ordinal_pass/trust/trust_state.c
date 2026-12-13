// Same public OpenSSL PKCS#7 test vector as crypt32/test_vectors.rs.
// Signature integrity and a successful trust policy must stay distinct.
#undef _WIN32_WINNT
#include "check.h"
#include <wincrypt.h>
struct _CRYPT_PROVIDER_DATA;
struct _CRYPT_PROVIDER_SGNR;
struct _CRYPT_PROVIDER_PRIVDATA;
#include <wintrust.h>
#include <softpub.h>

static const char signed_data[] =
    "MIIEfwYJKoZIhvcNAQcCoIIEcDCCBGwCAQExDTALBglghkgBZQMEAgEwKAYJKoZIhvcNAQcBoBsEGUhlbGxvIFBL"
    "Q1M3IFNpZ25lZCBXb3JsZCGgggJMMIICSDCCAbGgAwIBAgIUJEsY8WpdBz0CFTbm6ns0lEyHzBQwDQYJKoZIhvcN"
    "AQELBQAwNTEdMBsGA1UEAwwUUG9ydEZhY3RvcnkgUEZYIFRlc3QxFDASBgNVBAoMC1BvcnRGYWN0b3J5MCAXDTI2"
    "MTEyNTAyMTE0OFoYDzIwODEwODI4MDIxMTQ4WjA1MR0wGwYDVQQDDBRQb3J0RmFjdG9yeSBQRlggVGVzdDEUMBIG"
    "A1UECgwLUG9ydEZhY3RvcnkwgZ8wDQYJKoZIhvcNAQEBBQADgY0AMIGJAoGBALUTl4y830GGrTETdoBkWBOqgUph"
    "YHBEo0SMjsD2bGBgvrdnwKc112bwLdRe7B/BY2lm+Q6Dtu35ggfoy+JzxVTocff5dyNZTrppdyzqRdjN/fftaA4w"
    "DHu0As/dFbZii2rx2Zf6Ufp4YpXPhFrJ8CMfvqdA+BYVXrV8mXR46jcDAgMBAAGjUzBRMB0GA1UdDgQWBBQLrr8N"
    "RiS6FypVc2NLU3XP5SoTGzAfBgNVHSMEGDAWgBQLrr8NRiS6FypVc2NLU3XP5SoTGzAPBgNVHRMBAf8EBTADAQH/"
    "MA0GCSqGSIb3DQEBCwUAA4GBAGKTabTYWCHS1EMPuVnHXRvDAMzGItLWZxc9rXwanT93RN9sz6zWJcFByFsGnvna"
    "LUyHc3YmPs1QxeTtIXTpk7+Y3bZcbSsJCgmAG2jXp8RLJHtZPTVcrhSLMM6QhUGQgCoOl8LBqDqw42Hwx7DIDSi3"
    "/86wDn3m3o3QI5B1jNiSMYIB3DCCAdgCAQEwTTA1MR0wGwYDVQQDDBRQb3J0RmFjdG9yeSBQRlggVGVzdDEUMBIG"
    "A1UECgwLUG9ydEZhY3RvcnkCFCRLGPFqXQc9AhU25up7NJRMh8wUMAsGCWCGSAFlAwQCAaCB5DAYBgkqhkiG9w0B"
    "CQMxCwYJKoZIhvcNAQcBMBwGCSqGSIb3DQEJBTEPFw0yNjExMjUwMjExNDhaMC8GCSqGSIb3DQEJBDEiBCD9q/ZK"
    "Up2w92ryd9C254J3+7AEb0srRzpNSa+4y5C5mjB5BgkqhkiG9w0BCQ8xbDBqMAsGCWCGSAFlAwQBKjALBglghkgB"
    "ZQMEARYwCwYJYIZIAWUDBAECMAoGCCqGSIb3DQMHMA4GCCqGSIb3DQMCAgIAgDANBggqhkiG9w0DAgIBQDAHBgUr"
    "DgMCBzANBggqhkiG9w0DAgIBKDANBgkqhkiG9w0BAQEFAASBgC5yxo24jP90aXVF0QYvHgJcF5tWDGMFaX5afSDZ"
    "LHl5cS1BeelplWS6TPoURCw5QWSclgtuOEighLeMjTu5uNRsB1PeyBPxLJJask4bk8BAXnj/LQ5BHFwbxJUwAMRg"
    "0z949rJ5HzFzRp7l1e35xGTNRRrbmoT0iq75iJW8L+0K";

typedef HRESULT (WINAPI *Step)(PCRYPT_PROVIDER_DATA);
typedef BOOL (WINAPI *CheckCert)(PCRYPT_PROVIDER_DATA,DWORD,BOOL,DWORD);
#define ENTRY(variable,library,name) __typeof__(&name) variable = (void *)GetProcAddress(library, #name); CHECK(variable)
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE certs = LoadLibraryA("crypt32.dll"), wt = LoadLibraryA("wintrust.dll");
    HMODULE soft = LoadLibraryA("softpub.dll");
    CHECK(certs && wt && soft);
    ENTRY(decode,certs,CryptStringToBinaryA);
    ENTRY(dup,certs,CertDuplicateCertificateChain);
    ENTRY(release,certs,CertFreeCertificateChain);
    ENTRY(policy,certs,CertVerifyCertificateChainPolicy);
    ENTRY(verify,wt,WinVerifyTrust);
    ENTRY(provider,wt,WTHelperProvDataFromStateData);
    ENTRY(signer,wt,WTHelperGetProvSignerFromChain);
    ENTRY(cert,wt,WTHelperGetProvCertFromChain);
    Step valid = (void *)GetProcAddress(wt,"WTHelperCertCheckValidSignature");
    Step load = (void *)GetProcAddress(soft,MAKEINTRESOURCEA(23));
    Step signature = (void *)GetProcAddress(soft,MAKEINTRESOURCEA(24));
    Step chain = (void *)GetProcAddress(wt,"WintrustCertificateTrust");
    CheckCert annotate = (void *)GetProcAddress(soft,MAKEINTRESOURCEA(19));
    Step final = (void *)GetProcAddress(soft,MAKEINTRESOURCEA(18));
    Step cleanup = (void *)GetProcAddress(soft,MAKEINTRESOURCEA(20));
    CHECK(valid && load && signature && chain && annotate && final && cleanup);

    BYTE der[2048];
    DWORD size = sizeof(der);
    CHECK(decode(signed_data,0,CRYPT_STRING_BASE64,der,&size,NULL,NULL));
    GUID action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    WINTRUST_BLOB_INFO blob = {0};
    blob.cbStruct = sizeof(blob);
    blob.cbMemObject = size;
    blob.pbMemObject = der;
    WINTRUST_DATA wtd = {0};
    wtd.cbStruct = sizeof(wtd);
    wtd.dwUIChoice = WTD_UI_NONE;
    wtd.dwUnionChoice = WTD_CHOICE_BLOB;
    wtd.pBlob = &blob;
    DWORD errors[TRUSTERROR_MAX_STEPS] = {0};
    CRYPT_PROVIDER_DATA data = {0};
    data.cbStruct = sizeof(data);
    data.pWintrustData = &wtd;
    data.pgActionID = &action;
    data.cdwTrustStepErrors = TRUSTERROR_MAX_STEPS;
    data.padwTrustStepErrors = errors;
    CHECK(load(&data) == S_OK && signature(&data) == S_OK);
    CHECK(valid(&data) == S_OK);
    der[size-1] ^= 1;
    CHECK(FAILED(valid(&data)));
    der[size-1] ^= 1;
    CHECK(valid(&data) == S_OK);
    CHECK(chain(&data) == S_OK && annotate(&data,0,FALSE,0));
    CHECK(!data.pasSigners[0].pasCertChain[0].fTrustedRoot);
    CHECK(final(&data) == S_FALSE && errors[TRUSTERROR_STEP_FINAL_POLICYPROV] != 0);
    CHECK(cleanup(&data) == S_OK);
    CHECK(data.hMsg == NULL);

    wtd.dwStateAction = WTD_STATEACTION_VERIFY;
    CHECK(verify(NULL,&action,&wtd) == CERT_E_UNTRUSTEDROOT);
    HANDLE state = wtd.hWVTStateData;
    PCRYPT_PROVIDER_DATA pd = provider(state);
    CHECK(pd && pd->dwFinalError == (DWORD)CERT_E_UNTRUSTEDROOT && pd->dwSubjectChoice == WTD_CHOICE_BLOB);
    PCRYPT_PROVIDER_SGNR s = signer(pd,0,FALSE,0);
    CHECK(s && s->pChainContext && s->dwError == (DWORD)CERT_E_UNTRUSTEDROOT);
    PCRYPT_PROVIDER_CERT leaf = cert(s,0);
    CHECK(leaf && !leaf->fTrustedRoot && leaf->dwError && leaf->pChainElement);
    PCCERT_CHAIN_CONTEXT held = dup(s->pChainContext);
    CHECK(held && (held->TrustStatus.dwErrorStatus & CERT_TRUST_IS_UNTRUSTED_ROOT));
    s->dwError = 0;
    pd->dwFinalError = 0;
    leaf->fTrustedRoot = TRUE;
    CHECK(valid(pd) == CERT_E_UNTRUSTEDROOT);
    wtd.dwStateAction = WTD_STATEACTION_CLOSE;
    CHECK(verify(NULL,&action,&wtd) == ERROR_SUCCESS);
    CHECK(!wtd.hWVTStateData && !provider(state));
    CERT_CHAIN_POLICY_STATUS result = { .cbSize = sizeof(result) };
    CHECK(policy(CERT_CHAIN_POLICY_BASE,held,NULL,&result));
    CHECK(result.dwError == (DWORD)CERT_E_UNTRUSTEDROOT);
    release(held);
    puts("PASS trust_state");
    return 0;
}
