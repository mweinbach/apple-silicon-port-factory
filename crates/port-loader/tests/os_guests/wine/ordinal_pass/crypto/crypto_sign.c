// Generated test-only RSA key in a verification context. Never persisted.
#undef _WIN32_WINNT
#include "check.h"
#include <wincrypt.h>
#define API(lib,name) __typeof__(&name) p##name=(__typeof__(&name))(void *)GetProcAddress(lib,#name); CHECK(p##name)

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE c=LoadLibraryW(L"crypt32.dll"), a=LoadLibraryW(L"advapi32.dll");
    CHECK(c && a);
    API(a,CryptAcquireContextW);
    API(a,CryptGenKey);
    API(a,CryptDestroyKey);
    API(a,CryptReleaseContext);
    API(c,CertCreateSelfSignCertificate);
    API(c,CertFreeCertificateContext);
    API(c,CryptAcquireCertificatePrivateKey);
    API(c,CryptFindCertificateKeyProvInfo);
    API(c,CryptExportPublicKeyInfo);
    API(c,CryptSignCertificate);
    API(c,CryptSignAndEncodeCertificate);
    API(c,CryptVerifyCertificateSignature);
    API(c,CryptSetKeyIdentifierProperty);
    HCRYPTPROV provider=0;
    HCRYPTKEY key=0;
    CHECK(pCryptAcquireContextW(&provider,NULL,NULL,PROV_RSA_AES,CRYPT_VERIFYCONTEXT));
    DWORD len=0;
    CHECK(!pCryptExportPublicKeyInfo(provider,AT_SIGNATURE,1,NULL,&len));
    CHECK(pCryptGenKey(provider,AT_SIGNATURE,2048u<<16,&key));
    CHECK(pCryptDestroyKey(key));
    CHECK(pCryptExportPublicKeyInfo(provider,AT_SIGNATURE,1,NULL,&len) && len<1024);
    BYTE raw[1024];
    memset(raw,0xa5,sizeof(raw));
    CERT_PUBLIC_KEY_INFO *pub=(CERT_PUBLIC_KEY_INFO *)(raw+1);
    len--;
    CHECK(!pCryptExportPublicKeyInfo(provider,AT_SIGNATURE,1,pub,&len));
    CHECK(GetLastError()==ERROR_MORE_DATA && raw[1]==0xa5);
    CHECK(pCryptExportPublicKeyInfo(provider,AT_SIGNATURE,1,pub,&len));
    CHECK(!strcmp(pub->Algorithm.pszObjId,szOID_RSA_RSA) && pub->PublicKey.cbData>256);
    BYTE subject[]={0x30,0};
    CERT_NAME_BLOB name={sizeof(subject),subject};
    BYTE nul[]={5,0};
    CRYPT_ALGORITHM_IDENTIFIER alg={szOID_RSA_SHA256RSA,{2,nul}};
    PCCERT_CONTEXT cert=pCertCreateSelfSignCertificate(provider,&name,0,NULL,&alg,NULL,NULL,NULL);
    CHECK(cert && pCryptReleaseContext(provider,0));
    CHECK(pCryptVerifyCertificateSignature(0,1,cert->pbCertEncoded,cert->cbCertEncoded,pub));
    CHECK(pCryptFindCertificateKeyProvInfo(cert,0,NULL));
    DWORD spec=0;
    BOOL owned=TRUE;
    CHECK(pCryptAcquireCertificatePrivateKey(cert,CRYPT_ACQUIRE_CACHE_FLAG|CRYPT_ACQUIRE_COMPARE_KEY_FLAG,
                                           NULL,&provider,&spec,&owned));
    CHECK(provider && spec==AT_SIGNATURE && !owned);
    BYTE encoded[1024];
    int input=42;
    len=sizeof(encoded);
    CHECK(pCryptSignAndEncodeCertificate(provider,spec,1,X509_INTEGER,&input,&alg,NULL,encoded,&len));
    CHECK(pCryptVerifyCertificateSignature(0,1,encoded,len,pub));
    encoded[len-1]^=1;
    CHECK(!pCryptVerifyCertificateSignature(0,1,encoded,len,pub));
    CRYPT_ALGORITHM_IDENTIFIER hash={szOID_NIST_sha256,{0,NULL}};
    len=sizeof(encoded);
    CHECK(pCryptSignCertificate(0,0,1,(const BYTE *)"abc",3,&hash,NULL,encoded,&len));
    CHECK(len==32 && encoded[0]==0xba && encoded[31]==0xad);
    CRYPT_HASH_BLOB id={32,encoded};
    CHECK(pCryptSetKeyIdentifierProperty(&id,11,CRYPT_KEYID_SET_NEW_FLAG,NULL,NULL,&name));
    CHECK(!pCryptSetKeyIdentifierProperty(&id,11,CRYPT_KEYID_SET_NEW_FLAG,NULL,NULL,&name));
    CHECK(GetLastError()==(DWORD)CRYPT_E_EXISTS);
    CHECK(pCryptSetKeyIdentifierProperty(&id,0,CRYPT_KEYID_DELETE_FLAG,NULL,NULL,NULL));
    CHECK(pCertFreeCertificateContext(cert));
    CHECK(!pCryptExportPublicKeyInfo(provider,spec,1,NULL,&len));
    puts("PASS crypto_sign");
    return 0;
}
