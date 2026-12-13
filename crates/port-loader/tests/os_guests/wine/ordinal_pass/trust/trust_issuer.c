// Same synthetic public issuer certificate as the provider lookup test.
// All store handles in this test use CERT_STORE_PROV_MEMORY.
#undef _WIN32_WINNT
#include "check.h"
#include <wincrypt.h>

static const char public_certificate[] =
    "MIIBpTCCAUugAwIBAgIEAQAgAzAKBggqhkjOPQQDAjAcMRowGAYDVQQDDBFMb2NhbCB0ZXN0IGlzc3VlcjAeFw0y"
    "NjEyMTMxNjA5MDlaFw0yNjEyMjExNjA5MDlaMBwxGjAYBgNVBAMMEUxvY2FsIHRlc3QgaXNzdWVyMFkwEwYHKoZI"
    "zj0CAQYIKoZIzj0DAQcDQgAEey4itF2IMfQnn7A5VwsXz6cOfLR8PB3xeMUr5ZphqqKOR3fp3W+x0ep4LkZGtMxO"
    "Hf6Yd0JIczzkwqZTU+K2o6N7MHkwHQYDVR0OBBYEFIaMwpZi6grMw8PI0wH5FTWUCFw0MEcGA1UdIwRAMD6AFIaM"
    "wpZi6grMw8PI0wH5FTWUCFw0oSCkHjAcMRowGAYDVQQDDBFMb2NhbCB0ZXN0IGlzc3VlcoIEAQAgAzAPBgNVHRMB"
    "Af8EBTADAQH/MAoGCCqGSM49BAMCA0gAMEUCIF/oWEKwejMGSK14J7fXvD7uG7MaR2aueCViRHOsclaRAiEA9KXv"
    "A4v9ip6pxdO/HxTzV14B0jt5PAiss7a8H19tBD0=";

_Static_assert(sizeof(CTL_VERIFY_USAGE_PARA) == 56, "CTL_VERIFY_USAGE_PARA layout");
_Static_assert(sizeof(CTL_VERIFY_USAGE_STATUS) == 48, "CTL_VERIFY_USAGE_STATUS layout");
typedef PCCERT_CONTEXT (WINAPI *FindIssuer)(PCCERT_CONTEXT,DWORD,HCERTSTORE *,FILETIME *,DWORD,DWORD *,DWORD *);
#define ENTRY(variable,lib,name) __typeof__(&name) variable = (void *)GetProcAddress(lib,#name); CHECK(variable)
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE certs = LoadLibraryA("crypt32.dll"), trust = LoadLibraryA("wintrust.dll");
    HMODULE net = LoadLibraryA("cryptnet.dll");
    CHECK(certs && trust && net);
    ENTRY(decode, certs, CryptStringToBinaryA);
    ENTRY(openStore, certs, CertOpenStore);
    ENTRY(closeStore, certs, CertCloseStore);
    ENTRY(add, certs, CertAddEncodedCertificateToStore);
    ENTRY(create, certs, CertCreateCertificateContext);
    ENTRY(release, certs, CertFreeCertificateContext);
    FindIssuer find = (FindIssuer)GetProcAddress(trust,"WTHelperCertFindIssuerCertificate");
    __typeof__(&CertVerifyCTLUsage) verify = (void *)GetProcAddress(net,"CertDllVerifyCTLUsage");
    CHECK(find && verify);
    BYTE der[512];
    DWORD bytes = sizeof(der);
    CHECK(decode(public_certificate,0,CRYPT_STRING_BASE64,der,&bytes,NULL,NULL));
    HCERTSTORE store = openStore(CERT_STORE_PROV_MEMORY,0,0,0,NULL);
    CHECK(store);
    PCCERT_CONTEXT cert = NULL;
    CHECK(add(store,X509_ASN_ENCODING,der,bytes,CERT_STORE_ADD_ALWAYS,&cert));
    CHECK(cert && cert->pCertInfo);
    FILETIME when = cert->pCertInfo->NotBefore;
    DWORD flags = 0x7733, code = 0x5544;
    CHECK(!find(cert,1,&store,&when,0,&flags,&code));
    CHECK(flags == 0x7733 && code == 0x5544);
    PCCERT_CONTEXT parent = find(cert,1,&store,&when,X509_ASN_ENCODING,&flags,&code);
    CHECK(parent && !code && flags == 0x11111000);
    CHECK(parent->cbCertEncoded == bytes && !memcmp(parent->pbCertEncoded,der,bytes));
    CHECK(release(parent));
    der[bytes-1] ^= 1;
    PCCERT_CONTEXT damaged = create(X509_ASN_ENCODING, der,bytes);
    CHECK(damaged);
    CHECK(!find(damaged,1,&store,&when,X509_ASN_ENCODING,&flags,&code));
    CHECK(flags == 0 && code == (DWORD)TRUST_E_CERT_SIGNATURE);
    CHECK(release(damaged));

    CTL_VERIFY_USAGE_PARA params = {0};
    CTL_VERIFY_USAGE_STATUS status = {0};
    CTL_USAGE usage = {0};
    params.cbSize = sizeof(params);
    params.cCtlStore = params.cSignerStore = 1;
    params.rghCtlStore = params.rghSignerStore = &store;
    status.cbSize = sizeof(status);
    PCCTL_CONTEXT list = (PCCTL_CONTEXT)0x11;
    PCCERT_CONTEXT signer = (PCCERT_CONTEXT)0x22;
    status.ppCtl = &list;
    status.ppSigner = &signer;
    CHECK(!verify(0x10001,CTL_CERT_SUBJECT_TYPE,(void *)cert,&usage,3,&params,&status));
    CHECK(status.dwError == (DWORD)CRYPT_E_NOT_IN_CTL && GetLastError() == status.dwError);
    CHECK(list == (PCCTL_CONTEXT)0x11 && signer == (PCCERT_CONTEXT)0x22);
    CHECK(!verify(0x10001,CTL_CERT_SUBJECT_TYPE,(void *)cert,&usage,0x80,&params,&status));
    CHECK(status.dwError == ERROR_INVALID_PARAMETER);
    CHECK(release(cert));
    CHECK(closeStore(store,0));
    puts("PASS trust_issuer");
    return 0;
}
