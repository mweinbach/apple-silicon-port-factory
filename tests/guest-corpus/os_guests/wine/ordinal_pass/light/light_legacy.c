#undef _WIN32_WINNT
#include "check.h"
#define SLOT(n, type) ((type)(void *)GetProcAddress(lib, MAKEINTRESOURCEA(n)))
typedef void (WINAPI *fix_fn)(LPSTR);
typedef LPSTR (WINAPI *path_fn)(LPCSTR, LPSTR, UINT);
typedef LPWSTR (WINAPI *pathw_fn)(LPCWSTR, LPWSTR, UINT);
typedef LPSTR (WINAPI *case_fn)(LPSTR);
typedef LPWSTR (WINAPI *casew_fn)(LPWSTR);
typedef HRESULT (WINAPI *client_fn)(HWND, LPCWSTR);
typedef HRESULT (WINAPI *direct_fn)(HWND, HKEY, LPCWSTR);
typedef HRESULT (WINAPI *indirect_fn)(HWND, HKEY, LPCWSTR, LPCWSTR);
typedef HRESULT (WINAPI *map_fn)(HRESULT);
typedef BOOL (WINAPI *spi_fn)(UINT, BOOL *);

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    HMODULE lib = LoadLibraryW(L"shlwapi.dll");
    HMODULE core = LoadLibraryW(L"shcore.dll");
    CHECK(lib && core);
    fix_fn fix = SLOT(447, fix_fn);
    path_fn next = SLOT(449, path_fn);
    pathw_fn nextw = SLOT(450, pathw_fn);
    case_fn upper = SLOT(451, case_fn), lower = SLOT(453, case_fn);
    casew_fn upperw = SLOT(452, casew_fn), lowerw = SLOT(454, casew_fn);
    CHECK(fix && next && nextw && upper && lower && upperw && lowerw);
    CHECK(!GetProcAddress(lib, "#449") && !GetProcAddress(lib, "NextPathA"));
    char src[] = ";; c:/Temp ;abcd;z";
    char buf[11];
    memset(buf, '~', sizeof(buf));
    LPSTR second = next(src, buf, 10);
    CHECK(second == src + 12 && !strcmp(buf, "c:/Temp") && buf[10] == '~');
    fix(buf);
    CHECK(upper(buf) == buf && !strcmp(buf, "C:\\TEMP"));
    CHECK(lower(buf) == buf && !strcmp(buf, "c:\\temp"));
    CHECK(next(second, buf, 3) == src + 17 && !strcmp(buf, "ab") && buf[3] == 't');
    WCHAR list[] = L" ;;x;yz", dst[5] = {7,7,7,7,7};
    LPWSTR tail = nextw(list + 1, dst, 4);
    CHECK(tail == list + 5 && !wcscmp(dst, L"x") && dst[4] == 7);
    CHECK(upperw(dst) == dst && dst[0] == 'X');
    CHECK(lowerw(dst) == dst && dst[0] == 'x');

    client_fn client = SLOT(467, client_fn);
    indirect_fn indirect = SLOT(468, indirect_fn);
    direct_fn direct = SLOT(469, direct_fn);
    CHECK(client && indirect && direct);
    CHECK((void *)client == (void *)GetProcAddress(lib, "SHRunIndirectRegClientCommand"));
    CHECK(client(NULL, NULL) == E_INVALIDARG);
    CHECK(direct(NULL, HKEY_CURRENT_USER, L"MissingLightClient8bda0801") ==
          HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND));
    WCHAR large[252];
    for (int i = 0; i < 251; ++i) large[i] = L'Z';
    large[251] = 0;
    CHECK(indirect(NULL, HKEY_CURRENT_USER, NULL, large) == HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER));
    map_fn map = SLOT(485, map_fn);
    map_fn alias = (map_fn)(void *)GetProcAddress(core, MAKEINTRESOURCEA(103));
    CHECK(map && alias);
    CHECK(map(HRESULT_FROM_WIN32(ERROR_PATH_NOT_FOUND)) == STG_E_FILENOTFOUND);
    CHECK(alias(E_ACCESSDENIED) == STG_E_ACCESSDENIED && alias(E_INVALIDARG) == E_INVALIDARG);
    spi_fn query = SLOT(537, spi_fn);
    BOOL value = 0x34567;
    CHECK(query && !query(3, &value) && value == 0x34567);
    CHECK(query(SPI_GETANIMATION, &value) && (value == TRUE || value == FALSE));
    puts("PASS light_legacy");
    return 0;
}
