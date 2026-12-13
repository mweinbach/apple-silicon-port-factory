#undef _WIN32_WINNT
#include "check.h"
#include <wincrypt.h>
#include <stddef.h>
#define API(dll, name)                                               \
    __typeof__(&name) f_##name = (void *)GetProcAddress(dll, #name); \
    CHECK(f_##name)
_Static_assert(sizeof(CERT_PHYSICAL_STORE_INFO) == 48, "Win64 physical store");
_Static_assert(offsetof(CERT_PHYSICAL_STORE_INFO, OpenParameters) == 24, "nested data");
_Static_assert(offsetof(CERT_PHYSICAL_STORE_INFO, dwPriority) == 44, "priority");
typedef struct {
    DWORD calls, errors, location, stop;
    __typeof__(&CertOpenStore) open_store;
    __typeof__(&CertCloseStore) close_store;
    __typeof__(&CertSetStoreProperty) set;
} visits;
static BOOL WINAPI visit(const void *system, DWORD flags, LPCWSTR name, PCERT_PHYSICAL_STORE_INFO info,
                         void *reserved, void *arg) {
    visits *v = arg;
    if (!v || !system || !info || !name)
        return FALSE;
    v->calls++;
    if ((v->location | CERT_PHYSICAL_STORE_PREDEFINED_ENUM_FLAG) != flags || reserved ||
        wcscmp(name, L".Default") || memcmp(system, L"MY", 6) || info->cbSize != 48 || info->dwPriority ||
        info->dwOpenEncodingType || info->dwOpenFlags != (v->location | CERT_STORE_READONLY_FLAG) ||
        info->dwFlags != CERT_PHYSICAL_STORE_REMOTE_OPEN_DISABLE_FLAG || !info->pszOpenStoreProvider ||
        strcmp(info->pszOpenStoreProvider, "SystemRegistry") || info->OpenParameters.cbData != 6 ||
        !info->OpenParameters.pbData || memcmp(info->OpenParameters.pbData, L"MY", 6)) {
        v->errors++;
        return FALSE;
    }
    HCERTSTORE h = v->open_store(info->pszOpenStoreProvider, info->dwOpenEncodingType, 0, info->dwOpenFlags,
                                 info->OpenParameters.pbData);
    if (!h) {
        v->errors++;
        return FALSE;
    }
    if (v->set(h, 0x8001, 0, NULL) || GetLastError() != (DWORD)E_ACCESSDENIED)
        v->errors++;
    if (!v->close_store(h, 0))
        v->errors++;
    if (v->stop) {
        SetLastError(0x701);
        return FALSE;
    }
    return TRUE;
}
int main(void) {
    HMODULE crypt = LoadLibraryW(L"crypt32.dll");
    CHECK(crypt);
    API(crypt, CertEnumPhysicalStore);
    API(crypt, CertOpenStore);
    API(crypt, CertCloseStore);
    API(crypt, CertSetStoreProperty);
    visits v = {
        0, 0, CERT_SYSTEM_STORE_CURRENT_USER, 0, f_CertOpenStore, f_CertCloseStore, f_CertSetStoreProperty};
    BYTE buffer[] = {0x7a, 'M', 0, 'Y', 0, 0, 0, 0x7a};
    CHECK(f_CertEnumPhysicalStore(buffer + 1, v.location, &v, visit));
    CHECK(v.calls == 1 && !v.errors && buffer[0] == 0x7a && buffer[7] == 0x7a);
    v.location = CERT_SYSTEM_STORE_LOCAL_MACHINE;
    v.stop = 1;
    CHECK(!f_CertEnumPhysicalStore(L"MY", v.location, &v, visit) && GetLastError() == 0x701);
    CHECK(v.calls == 2 && !v.errors);
    CHECK(!f_CertEnumPhysicalStore(L"MY", v.location | CERT_SYSTEM_STORE_RELOCATE_FLAG, &v, visit));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    CHECK(!f_CertEnumPhysicalStore(L"UserDS", CERT_SYSTEM_STORE_CURRENT_USER, &v, visit));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED && v.calls == 2);
    HCERTSTORE h = f_CertOpenStore(CERT_STORE_PROV_PHYSICAL_W, 0, 0, v.location | CERT_STORE_READONLY_FLAG,
                                   L"MY\\.Default");
    CHECK(h && !f_CertSetStoreProperty(h, 0x8001, 0, NULL) && GetLastError() == (DWORD)E_ACCESSDENIED);
    CHECK(f_CertCloseStore(h, 0));
    CHECK(!f_CertOpenStore(CERT_STORE_PROV_PHYSICAL_W, 0, 0, v.location, L"MY\\.Missing"));
    CHECK(GetLastError() == ERROR_NOT_SUPPORTED);
    puts("PASS crypt32_physical");
    return 0;
}
