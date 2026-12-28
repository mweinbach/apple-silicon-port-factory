// URLMON private IE entry points and the canonical string borrowed from IUri.
#undef _WIN32_WINNT
#include "check.h"

typedef BOOL (WINAPI *protected_fn)(LPCWSTR);
typedef int (WINAPI *sqm_fn)(DWORD, DWORD);
typedef void (WINAPI *command_fn)(DWORD, DWORD, DWORD, DWORD);
typedef int (WINAPI *mode_fn)(DWORD, DWORD, DWORD);
typedef HRESULT (WINAPI *profile_fn)(DWORD);
typedef void (WINAPI *flush_fn)(void);
typedef HRESULT (WINAPI *uri_fn)(LPCWSTR, DWORD, DWORD_PTR, void **);
typedef LPCWSTR (WINAPI *canonical_fn)(void *);
typedef ULONG (WINAPI *release_fn)(void *);

#define SLOT(type, id) ((type)(void *)GetProcAddress(lib, MAKEINTRESOURCEA(id)))
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE lib = LoadLibraryA("urlmon.dll");
    HMODULE rt = LoadLibraryA("iertutil.dll");
    CHECK(lib && rt);
    protected_fn protected_url = SLOT(protected_fn, 111);
    sqm_fn bits = SLOT(sqm_fn, 410), increment = SLOT(sqm_fn, 414);
    command_fn command = SLOT(command_fn, 423);
    mode_fn mode = SLOT(mode_fn, 444);
    profile_fn profile = SLOT(profile_fn, 446);
    flush_fn flush = SLOT(flush_fn, 455);
    CHECK(protected_url && bits && increment && command && mode && profile && flush);
    const char *private_names[] = {
        "IsProtectedModeURL", "LogSqmBits", "LogSqmIncrement",
        "LogSqmUXCommandOffsetInternal", "MapUriToBrowserEmulationState",
        "CoInternetGetBrowserProfile", "FlushUrlmonZonesCache",
        "#111", "#410", "#414", "#423", "#444", "#446", "#455"
    };
    for (unsigned i = 0; i < sizeof(private_names) / sizeof(*private_names); ++i)
        CHECK(!GetProcAddress(lib, private_names[i]));
    SetLastError(0x7123);
    CHECK(protected_url(L"https://site.invalid/a") && !protected_url(NULL));
    CHECK(!protected_url(L"relative"));
    CHECK(bits(8, ~0u) == 0 && increment(8, 1) == 0);
    command(1, 2, 3, 4);
    CHECK(mode(1, 2, 3) == 0);
    CHECK(profile(~0u) == E_NOTIMPL);
    flush();
    CHECK(GetLastError() == 0x7123);
    uri_fn create = (uri_fn)(void *)GetProcAddress(lib, "CreateUri");
    canonical_fn canonical = (canonical_fn)(void *)GetProcAddress(rt, "wine_get_canonicalized_uri");
    CHECK(create && canonical && !canonical(NULL));
    void *uri = NULL;
    CHECK(create(L"HTTPS://Site.Invalid:443/one/../two three?x=1#f", 0, 0, &uri) == S_OK && uri);
    LPCWSTR text = canonical(uri);
    CHECK(text && !wcscmp(text, L"https://site.invalid/two%20three?x=1#f"));
    CHECK(text == canonical(uri));
    CHECK(((release_fn)(*(void ***)uri)[2])(uri) == 0);
    puts("PASS internet_urlmon_slots");
    return 0;
}
