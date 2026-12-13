// The public test certificate never leaves this process.
#undef _WIN32_WINNT
#include "check.h"
#include <wincrypt.h>
#define API(name) __typeof__(&name) p##name=(__typeof__(&name))(void *)GetProcAddress(c,#name); CHECK(p##name)
int main(void){
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE c=LoadLibraryW(L"crypt32.dll");
    CHECK(c);
    API(CertOpenStore);
    API(CertCloseStore);
    API(CertCreateSelfSignCertificate);
    API(CertFreeCertificateContext);
    API(CertAddCertificateContextToStore);
    API(CertEnumCertificatesInStore);
    API(PFXExportCertStore);
    API(PFXExportCertStoreEx);
    API(PFXVerifyPassword);
    API(PFXImportCertStore);
    BYTE name_bytes[]={0x30,0};
    CERT_NAME_BLOB name={2,name_bytes};
    PCCERT_CONTEXT cert=pCertCreateSelfSignCertificate(0,&name,CERT_CREATE_SELFSIGN_NO_KEY_INFO,NULL,NULL,NULL,NULL,NULL);
    HCERTSTORE store=pCertOpenStore(CERT_STORE_PROV_MEMORY,0,0,0,NULL);
    CHECK(cert && store);
    CHECK(pCertAddCertificateContextToStore(store,cert,CERT_STORE_ADD_ALWAYS,NULL));
    CRYPT_DATA_BLOB packet={0};
    LPCWSTR secret=L"public fixture";
    CHECK(!pPFXExportCertStore(store,&packet,secret,REPORT_NO_PRIVATE_KEY));
    CHECK(GetLastError()==(DWORD)CRYPT_E_NOT_FOUND);
    CHECK(pPFXExportCertStore(store,&packet,secret,0));
    BYTE bytes[4096];
    CHECK(packet.cbData<sizeof(bytes)-1);
    memset(bytes,0xa5,sizeof(bytes));
    packet.pbData=bytes+1;
    packet.cbData--;
    CHECK(!pPFXExportCertStoreEx(store,&packet,secret,NULL,0));
    CHECK(GetLastError()==ERROR_MORE_DATA && bytes[1]==0xa5);
    CHECK(pPFXExportCertStoreEx(store,&packet,secret,NULL,0));
    CHECK(bytes[0]==0xa5 && bytes[packet.cbData+1]==0xa5);
    CHECK(pPFXVerifyPassword(&packet,secret,0));
    CHECK(!pPFXVerifyPassword(&packet,L"negative control",0) && GetLastError()==ERROR_INVALID_PASSWORD);
    HCERTSTORE restored=pPFXImportCertStore(&packet,secret,PKCS12_NO_PERSIST_KEY);
    CHECK(restored);
    PCCERT_CONTEXT other=pCertEnumCertificatesInStore(restored,NULL);
    CHECK(other && other->cbCertEncoded==cert->cbCertEncoded);
    CHECK(!memcmp(other->pbCertEncoded,cert->pbCertEncoded,other->cbCertEncoded));
    CHECK(!pCertEnumCertificatesInStore(restored,other));
    packet.pbData[packet.cbData-8]^=1;
    CHECK(!pPFXVerifyPassword(&packet,secret,0));
    CHECK(pCertFreeCertificateContext(cert));
    CHECK(pCertCloseStore(restored,0) && pCertCloseStore(store,0));
    puts("PASS crypto_pfx");
    return 0;
}
