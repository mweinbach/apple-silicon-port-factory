// Exercise the registered callback against a disconnected WinLDAP context.
// This probe never opens a connection and does not consult a system store.
#undef _WIN32_WINNT
#include "check.h"
#include <wincrypt.h>
#include <winldap.h>
#include <winwlx.h>

_Static_assert(sizeof(CERT_STORE_PROV_INFO) == 40, "CERT_STORE_PROV_INFO layout");
_Static_assert(sizeof(CERT_LDAP_STORE_OPENED_PARA) == 16, "CERT_LDAP_STORE_OPENED_PARA layout");
#define ENTRY(variable,library,name) __typeof__(&name) variable = (void *)GetProcAddress(library, #name); CHECK(variable)
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE net = LoadLibraryA("cryptnet.dll"), certs = LoadLibraryA("crypt32.dll");
    HMODULE directory = LoadLibraryA("wldap32.dll");
    CHECK(net && certs && directory);
    PFN_CERT_DLL_OPEN_STORE_PROV_FUNC open = (void *)GetProcAddress(net,"LdapProvOpenStore");
    CHECK(open);
    ENTRY(openStore,certs,CertOpenStore);
    ENTRY(closeStore,certs,CertCloseStore);
    ENTRY(first,certs,CertEnumCertificatesInStore);
    ENTRY(init,directory,ldap_initW);
    ENTRY(release,directory,ldap_unbind);
    ENTRY(get,certs,CryptGetOIDFunctionValue);
    ENTRY(add,certs,CryptRegisterOIDFunction);
    ENTRY(removeOid,certs,CryptUnregisterOIDFunction);
    typedef HRESULT (WINAPI *Register)(void);
    Register install = (void *)GetProcAddress(net,"DllRegisterServer");
    Register remove = (void *)GetProcAddress(net,"DllUnregisterServer");
    CHECK(install && remove && install() == S_OK && install() == S_OK);
    LPCSTR ids[] = { "Ldap", CERT_STORE_PROV_LDAP_W };
    for (unsigned i = 0; i != 2; ++i) {
        WCHAR buf[64] = {0};
        DWORD kind = 0, size = sizeof(buf);
        CHECK(get(0,CRYPT_OID_OPEN_STORE_PROV_FUNC,ids[i],L"FuncName",&kind,(BYTE *)buf,&size));
        CHECK(kind == REG_SZ && size == sizeof(L"LdapProvOpenStore"));
        CHECK(!wcscmp(buf,L"LdapProvOpenStore"));
    }
    CHECK(add(0,CRYPT_OID_OPEN_STORE_PROV_FUNC,ids[1],L"other.dll","Other"));
    CHECK(install() == E_ACCESSDENIED);
    CHECK(remove() == S_OK && remove() == S_OK);
    WCHAR buf[64] = {0};
    DWORD kind = 0, size = sizeof(buf);
    CHECK(!get(0,CRYPT_OID_OPEN_STORE_PROV_FUNC,ids[0],L"Dll",&kind,(BYTE *)buf,&size));
    CHECK(get(0,CRYPT_OID_OPEN_STORE_PROV_FUNC,ids[1],L"Dll",&kind,(BYTE *)buf,&size));
    CHECK(!wcscmp(buf,L"other.dll"));
    CHECK(removeOid(0,CRYPT_OID_OPEN_STORE_PROV_FUNC,ids[1]));
    LDAP *ld = init(NULL,0);
    CHECK(ld);
    HCERTSTORE memory = openStore(CERT_STORE_PROV_MEMORY,0,0,0,NULL);
    CHECK(memory);
    CERT_LDAP_STORE_OPENED_PARA params = { ld, L"ldap:///CN=Unit%20test?cACertificate;binary?base" };
    DWORD flags = CERT_STORE_READONLY_FLAG | CERT_LDAP_STORE_OPENED_FLAG;
    BYTE info[sizeof(CERT_STORE_PROV_INFO)+2] = {0};
    info[0] = info[sizeof(info)-1] = 0xa7;
    DWORD cb = sizeof(CERT_STORE_PROV_INFO);
    memcpy(info+1,&cb,sizeof(cb));
    BYTE saved[sizeof(info)];
    memcpy(saved,info,sizeof(info));
    PCERT_STORE_PROV_INFO output = (void *)(info+1);
    CHECK(!open("Ldap",1,0,flags,&params,memory,output));
    CHECK(GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!open("Ldap",0,0,flags | CERT_LDAP_STORE_UNBIND_FLAG,&params,memory,output));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(!open(CERT_STORE_PROV_LDAP_W,0,0,flags,&params,memory,output));
    CHECK(GetLastError() == ERROR_BAD_NET_RESP);
    params.pwszLdapUrl = L"ldap:///CN=Unit%20test?cACertificate?sub";
    CHECK(!open("Ldap",0,0,flags,&params,memory,output));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(!memcmp(info,saved,sizeof(info)));
    CHECK(!first(memory,NULL));
    CHECK(closeStore(memory,0));
    CHECK(release(ld) == LDAP_SUCCESS);
    // A legacy guest notification must not dereference identity fields
    // or change the notification block. No host callback is registered.
    _Static_assert(sizeof(WLX_NOTIFICATION_INFO) == 56, "Win64 WLX event layout");
    typedef void (WINAPI *LogoffCallback)(PWLX_NOTIFICATION_INFO);
    LogoffCallback ifLogoff = (void *)GetProcAddress(net,"CryptnetWlxLogoffEvent");
    CHECK(ifLogoff);
    WLX_NOTIFICATION_INFO event = { .Size = sizeof(event) };
    WLX_NOTIFICATION_INFO previous = event;
    SetLastError(0x6644);
    ifLogoff(&event);
    CHECK(GetLastError() == 0x6644 && !memcmp(&event,&previous,sizeof(event)));
    puts("PASS trust_ldap");
    return 0;
}
