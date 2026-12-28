/* Isolated guest-only registry. Public BER headers and store names only. */
#undef _WIN32_WINNT
#include "check.h"
#include <wincrypt.h>

#define API(dll, name)                                               \
    __typeof__(&name) f_##name = (void *)GetProcAddress(dll, #name); \
    CHECK(f_##name)
static const BYTE packet[] = {0x30, 0x16, 2,    1, 3, 0x30, 0x11, 6, 9, 0x2a, 0x86, 0x48,
                              0x86, 0xf7, 0x0d, 1, 7, 1,    0xa0, 4, 4, 2,    0x30, 0};
_Static_assert(sizeof(CRYPT_DATA_BLOB) == 16 && sizeof(CERT_SYSTEM_STORE_INFO) == 4, "wincrypt.h ABI");
typedef struct {
    DWORD calls, flags, errors, bits, roots, stop;
    __typeof__(&CertOpenStore) open_store;
    __typeof__(&CertCloseStore) close_store;
} visits;
static BOOL WINAPI visit(const void *raw, DWORD flags, PCERT_SYSTEM_STORE_INFO info, void *reserved,
                         void *arg) {
    visits *v = arg;
    if (!v || !raw || !info)
        return FALSE;
    LPCWSTR name = raw;
    if (flags != v->flags || reserved || info->cbSize != 4)
        v->errors++;
    if (!wcscmp(name, L"MY")) {
        v->bits |= 1;
        HCERTSTORE s = v->open_store(CERT_STORE_PROV_SYSTEM_W, 0, 0, flags, raw);
        if (!s || !v->close_store(s, 0))
            v->errors++;
    }
    if (!wcscmp(name, L"ROOT") || !wcscmp(name, L"Root")) {
        v->bits |= 2;
        v->roots++;
    }
    if (!wcscmp(name, L"Trust"))
        v->bits |= 4;
    if (!wcscmp(name, L"CA"))
        v->bits |= 8;
    if (!wcscmp(name, L"UserDS"))
        v->bits |= 16;
    if (!wcscmp(name, L"ExampleStore"))
        v->bits |= 32;
    if (!wcscmp(name, L"Nested"))
        v->errors++;
    v->calls++;
    if (v->stop == v->calls) {
        SetLastError(0x734);
        return FALSE;
    }
    return TRUE;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE crypt = LoadLibraryW(L"crypt32.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(crypt && adv);
    API(crypt, CertEnumSystemStore);
    API(crypt, CertOpenStore);
    API(crypt, CertCloseStore);
    API(crypt, PFXIsPFXBlob);
    API(adv, RegOverridePredefKey);
    API(adv, RegCreateKeyExW);
    API(adv, RegCloseKey);
    API(adv, RegDeleteTreeW);
    BYTE data[sizeof(packet)], raw[18];
    memcpy(data, packet, sizeof(data));
    memset(raw, 0x79, sizeof(raw));
    CRYPT_DATA_BLOB blob = {sizeof(data), data};
    memcpy(raw + 1, &blob, sizeof(blob));
    CHECK(f_PFXIsPFXBlob((PCRYPT_DATA_BLOB)(raw + 1)));
    CHECK(raw[0] == 0x79 && raw[17] == 0x79);
    data[4] = 2;
    CHECK(!f_PFXIsPFXBlob((PCRYPT_DATA_BLOB)(raw + 1)));
    data[4] = 3;
    data[1]++;
    CHECK(!f_PFXIsPFXBlob((PCRYPT_DATA_BLOB)(raw + 1)) && GetLastError() == (DWORD)CRYPT_E_ASN1_EOD);
    CHECK(!f_CertEnumSystemStore(0, NULL, NULL, NULL) && GetLastError() == ERROR_FILE_NOT_FOUND);
    visits v = {0, CERT_SYSTEM_STORE_LOCAL_MACHINE, 0, 0, 0, 1, f_CertOpenStore, f_CertCloseStore};
    CHECK(!f_CertEnumSystemStore(v.flags, NULL, &v, visit));
    CHECK(GetLastError() == 0x734 && v.calls == 1 && !v.errors);

    /* This probe runs solely against the runtime's process-local HKCU. */
    HKEY root = NULL, child = NULL;
    DWORD disp = 0;
    LPCWSTR branch = L"CertEnumSystemStoreProbe";
    CHECK(!f_RegCreateKeyExW(HKEY_CURRENT_USER, branch, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL,
                             &root, &disp));
    CHECK(disp == REG_CREATED_NEW_KEY);
    CHECK(!f_RegCreateKeyExW(root, L"Software\\Microsoft\\SystemCertificates\\ExampleStore\\Nested", 0, NULL,
                             REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL, &child, NULL));
    CHECK(!f_RegCloseKey(child));
    CHECK(!f_RegCreateKeyExW(root, L"Software\\Microsoft\\SystemCertificates\\ROOT", 0, NULL, REG_OPTION_VOLATILE,
                             KEY_ALL_ACCESS, NULL, &child, NULL));
    CHECK(!f_RegCloseKey(child));
    CHECK(!f_RegOverridePredefKey(HKEY_CURRENT_USER, root));
    CHECK(!f_RegCloseKey(root));
    visits all = {0, CERT_SYSTEM_STORE_CURRENT_USER, 0, 0, 0, 0, f_CertOpenStore, f_CertCloseStore};
    BOOL ok = f_CertEnumSystemStore(all.flags, NULL, &all, visit);
    CHECK(!f_RegOverridePredefKey(HKEY_CURRENT_USER, NULL));
    CHECK(!f_RegDeleteTreeW(HKEY_CURRENT_USER, branch));
    CHECK(ok && all.calls == 6 && all.bits == 63 && all.roots == 1 && all.errors == 0);
    puts("PASS crypt32_headers");
    return 0;
}
