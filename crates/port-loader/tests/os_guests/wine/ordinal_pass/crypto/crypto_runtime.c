// Per-handle parameter snapshots, cleanup re-entry and MSASN1 module binding.
#undef _WIN32_WINNT
#include "check.h"

typedef BOOL (WINAPI *create_fn)(DWORD, HANDLE *);
typedef void (WINAPI *cleanup_fn)(LPSTR, void *);
typedef BOOL (WINAPI *set_fn)(HANDLE, LPSTR, void *, cleanup_fn);
typedef BOOL (WINAPI *get_fn)(HANDLE, LPSTR, void **, cleanup_fn *);
typedef BOOL (WINAPI *close_fn)(HANDLE);
typedef void *(WINAPI *module_fn)(ULONG, ULONG, ULONG, ULONG, void *, void *, void *, ULONG *, ULONG);
typedef void (WINAPI *destroy_fn)(void *);
typedef DWORD (WINAPI *install_fn)(void *, DWORD, void *);
typedef void *(WINAPI *codec_fn)(DWORD);
typedef BOOL (WINAPI *uninstall_fn)(DWORD);

static HANDLE active;
static get_fn query;
static unsigned callback_count, good;
static int first, second;

static void WINAPI cleanup(LPSTR id, void *ptr) {
    void *value = NULL;
    int matches = !strcmp(id, "1.2.3.4");
    BOOL present = query(active, id, &value, NULL);
    if (matches && ((ptr == &first && present && value == &second) ||
                    (ptr == &second && !present && GetLastError() == ERROR_INVALID_HANDLE))) ++good;
    ++callback_count;
}

#define API(lib, type, name) ((type)(void *)GetProcAddress(lib, #name))
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE crypt = LoadLibraryW(L"crypt32.dll");
    HMODULE asn = LoadLibraryW(L"msasn1.dll");
    CHECK(crypt && asn);
    create_fn create = API(crypt, create_fn, CryptCreateAsyncHandle);
    set_fn set = API(crypt, set_fn, CryptSetAsyncParam);
    close_fn close_async = API(crypt, close_fn, CryptCloseAsyncHandle);
    query = API(crypt, get_fn, CryptGetAsyncParam);
    CHECK(create && set && query && close_async);
    CHECK(create(0, &active) && active);
    LPSTR key = "1.2.3.4";
    char input[] = "1.2.3.4";
    CHECK(set(active, input, &first, cleanup));
    input[0] = '5';
    cleanup_fn release = NULL;
    void *value = NULL;
    CHECK(query(active, key, &value, &release) && value == &first && release == cleanup);
    CHECK(set(active, key, &second, cleanup) && callback_count == 1 && good == 1);
    CHECK(close_async(active) && callback_count == 2 && good == 2);
    CHECK(!close_async(active) && GetLastError() == ERROR_INVALID_HANDLE);

    module_fn module = API(asn, module_fn, ASN1_CreateModule);
    destroy_fn destroy = API(asn, destroy_fn, ASN1_CloseModule);
    install_fn install = API(crypt, install_fn, I_CryptInstallAsn1Module);
    codec_fn encoder = API(crypt, codec_fn, I_CryptGetAsn1Encoder);
    codec_fn decoder = API(crypt, codec_fn, I_CryptGetAsn1Decoder);
    uninstall_fn uninstall = API(crypt, uninstall_fn, I_CryptUninstallAsn1Module);
    CHECK(module && destroy && install && encoder && decoder && uninstall);
    void *functions[] = { NULL };
    ULONG sizes[] = { 4 };
    void *m = module(0, 0x100, 0, 1, functions, functions, functions, sizes, 0x1234);
    CHECK(m && !install(m, 1, NULL));
    DWORD id = install(m, 0, NULL);
    CHECK(id && encoder(id) && decoder(id));
    CHECK(encoder(id) != decoder(id) && encoder(id) == encoder(id));
    CHECK(uninstall(id) && !decoder(id));
    destroy(m);
    puts("PASS crypto_runtime");
    return 0;
}
