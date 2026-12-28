#undef _WIN32_WINNT
#define UNICODE
#include "check.h"
#include <commctrl.h>
#include <uxtheme.h>
#include <vssym32.h>

#define LOAD(module, name)                                                                \
    __typeof__(&name) p##name = (__typeof__(&name))(void *)GetProcAddress(module, #name); \
    CHECK(p##name != NULL)

/* Tiny v3 style with a single button part. This is data only. */
static BYTE file[2048];
static BYTE *dir = file + 512;
static DWORD cursor = 16 + 6 * 8;
static void put(BYTE *p, DWORD value) {
    memcpy(p, &value, 4);
}
static DWORD text(const WCHAR *s) {
    DWORD start = cursor, n = (DWORD)wcslen(s);
    put(dir + cursor, n);
    memcpy(dir + cursor + 2, s, n * 2);
    cursor += 2 + n * 2;
    return start | 0x80000000;
}
static void resource(int i, const WCHAR *type, const WCHAR *name, const void *bytes, DWORD size) {
    DWORD ty = type ? text(type) : 6,
          id = name   ? text(name)
               : type ? 1
                      : 313,
          node = cursor, lang = node + 24;
    put(dir + 16 + 8 * i, ty);
    put(dir + 20 + 8 * i, 0x80000000 | node);
    put(dir + node + 12, name ? 1 : 0x10000);
    put(dir + node + 16, id);
    put(dir + node + 20, 0x80000000 | lang);
    put(dir + lang + 12, 0x10000);
    put(dir + lang + 20, lang + 24);
    put(dir + lang + 24, lang + 40 + 0x1000);
    put(dir + lang + 28, size);
    memcpy(dir + lang + 40, bytes, size);
    cursor += 64 + size;
}
static int fixture(const WCHAR *path) {
    const WORD version = 3;
    const WCHAR color[] = L"Sky\0", size[] = L"Normal\0", names[] = L"BUTTON_INI\0";
    const WCHAR ini[] = L"[Button.Pushbutton]\r\nBgType=BorderFill\r\nBorderSize=1\r\n"
                        L"FillColor=12 34 56\r\nBorderColor=60 70 80\r\nContentMargins=1,1,1,1\r\n"
                        L"TransitionDurations=2,0,121,82,0\r\n";
    const WCHAR namesBlock[] = {0, 0,   0,   0,   0,   0, 0, 0, 3, 'S', 'k', 'y',
                                4, 'B', 'l', 'u', 'e', 0, 0, 0, 0, 0,   0};
    put(dir + 12, 0x10005);
    resource(0, L"COLORNAMES", NULL, color, sizeof(color));
    resource(1, L"FILERESNAMES", NULL, names, sizeof(names));
    resource(2, L"PACKTHEM_VERSION", NULL, &version, sizeof(version));
    resource(3, L"SIZENAMES", NULL, size, sizeof(size));
    resource(4, L"TEXTFILE", L"BUTTON_INI", ini, sizeof(ini));
    resource(5, NULL, NULL, namesBlock, sizeof(namesBlock));
    CHECK(cursor <= sizeof(file) - 512);
    put(file, 0x5a4d);
    put(file + 60, 64);
    put(file + 64, 0x4550);
    put(file + 68, 0x18664);
    put(file + 84, 240);
    put(file + 88, 0x20b);
    put(file + 144, 0x1000 + cursor);
    put(file + 196, 16);
    put(file + 216, 0x1000);
    put(file + 220, cursor);
    put(file + 340, 0x1000);
    put(file + 344, cursor);
    put(file + 348, 512);
    HANDLE handle = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_NEW, 0, NULL);
    CHECK(handle != INVALID_HANDLE_VALUE);
    DWORD written = 0;
    CHECK(WriteFile(handle, file, sizeof(file), &written, NULL) && written == sizeof(file));
    CHECK(CloseHandle(handle));
    return 0;
}

typedef HRESULT(WINAPI *open_file_fn)(LPCWSTR, LPCWSTR, LPCWSTR, HANDLE *, DWORD);
typedef HRESULT(WINAPI *close_file_fn)(HANDLE);
typedef HRESULT(WINAPI *apply_fn)(HANDLE, const char *, HWND);
typedef HRESULT(WINAPI *defaults_fn)(LPCWSTR, LPWSTR, DWORD, LPWSTR, DWORD);
typedef HRESULT(WINAPI *enum_fn)(LPCWSTR, LPCWSTR, DWORD, LPWSTR);

typedef BOOLEAN(WINAPI *dark_fn)(void);
typedef BOOL(CALLBACK *theme_proc)(void *, LPCWSTR, LPCWSTR, LPCWSTR, void *, void *);
typedef HRESULT(WINAPI *themes_fn)(LPCWSTR, theme_proc, void *);
static int visits, measurements;
static BOOL CALLBACK visit(void *a, LPCWSTR fileName, LPCWSTR label, LPCWSTR tip, void *b, void *param) {
    if (!a && !b && !wcscmp(label, L"Sky") && !wcscmp(tip, L"Blue") && !wcscmp(fileName, param))
        visits++;
    return FALSE;
}
static int CALLBACK measure(HDC dc, LPWSTR text, int count, LPRECT rect, UINT flags, LPARAM param) {
    if (!dc || count != 3 || wcscmp(text, L"abc") || flags != (DT_SINGLELINE | DT_CALCRECT) ||
        param != (LPARAM)0x12345678abcdef01ULL)
        return 0;
    text[0] = '!';
    rect->right = 27;
    rect->bottom = 14;
    measurements++;
    return 14;
}
static int exercise(const WCHAR *path, const WCHAR *directory) {
    HMODULE u = LoadLibraryW(L"uxtheme.dll"), g = LoadLibraryW(L"gdi32.dll"), w = LoadLibraryW(L"user32.dll");
    CHECK(u && g && w);
    LOAD(u, OpenThemeData);
    LOAD(u, CloseThemeData);
    LOAD(u, GetThemeColor);
    LOAD(u, DrawThemeTextEx);
    LOAD(u, GetThemeDocumentationProperty);
    LOAD(u, GetThemeTransitionDuration);
    LOAD(u, DrawThemeBackgroundEx);
    LOAD(u, HitTestThemeBackground);
    LOAD(u, IsThemeActive);
    LOAD(u, EnableTheming);
    LOAD(u, GetCurrentThemeName);
    LOAD(g, CreateCompatibleDC);
    LOAD(g, CreateCompatibleBitmap);
    LOAD(g, SelectObject);
    LOAD(g, GetPixel);
    LOAD(g, DeleteDC);
    LOAD(g, DeleteObject);
    LOAD(w, DrawEdge);
    CHECK((void *)GetProcAddress(u, MAKEINTRESOURCEA(47)) == (void *)pDrawThemeBackgroundEx);
    dark_fn apps = (dark_fn)(void *)GetProcAddress(u, MAKEINTRESOURCEA(132));
    dark_fn system = (dark_fn)(void *)GetProcAddress(u, MAKEINTRESOURCEA(138));
    themes_fn themes = (themes_fn)(void *)GetProcAddress(u, MAKEINTRESOURCEA(8));
    CHECK(apps && system && themes);
    SetLastError(0x1234);
    CHECK(apps() && !system() && GetLastError() == 0x1234);
    CHECK(themes(directory, visit, (void *)path) == S_OK && visits == 1);
    WCHAR label[32];
    CHECK(pGetThemeDocumentationProperty(path, L"DisplayName", label, 32) == S_OK && !wcscmp(label, L"Sky"));
    CHECK(pIsThemeActive());
    HTHEME theme = pOpenThemeData(NULL, L"Button");
    CHECK(theme);
    COLORREF color = 0;
    CHECK(pGetThemeColor(theme, 1, 1, TMT_FILLCOLOR, &color) == S_OK && color == RGB(12, 34, 56));
    DWORD duration = 0;
    CHECK(pGetThemeTransitionDuration(theme, 1, 2, 1, 6000, &duration) == S_OK && duration == 82);
    HDC dc = pCreateCompatibleDC(NULL);
    HBITMAP bitmap = pCreateCompatibleBitmap(dc, 8, 8);
    CHECK(dc && bitmap);
    pSelectObject(dc, bitmap);
    RECT rect = {0, 0, 8, 8};
    CHECK(pDrawThemeBackgroundEx(theme, dc, 1, 1, &rect, NULL) == S_OK);
    CHECK(pGetPixel(dc, 0, 3) == RGB(60, 70, 80) && pGetPixel(dc, 2, 2) == color);
    WORD code = 0;
    POINT pt = {0, 3};
    CHECK(pHitTestThemeBackground(theme, dc, 1, 1, 0, &rect, NULL, pt, &code) == S_OK && code == HTLEFT);
    CHECK(pDrawEdge(dc, &rect, EDGE_RAISED, BF_ADJUST | BF_RECT));
    CHECK(rect.left == 2 && rect.top == 2 && rect.right == 6 && rect.bottom == 6);
    DTTOPTS opts = {0};
    opts.dwSize = sizeof(opts);
    opts.dwFlags = DTT_CALLBACK | DTT_CALCRECT;
    opts.pfnDrawTextCallback = measure;
    opts.lParam = (LPARAM)0x12345678abcdef01ULL;
    WCHAR original[] = L"abc";
    CHECK(pDrawThemeTextEx(theme, dc, 1, 1, original, 3, DT_SINGLELINE, &rect, &opts) == S_OK);
    CHECK(original[0] == 'a' && measurements == 1 && rect.right == 27 && rect.bottom == 14);
    CHECK(pDeleteDC(dc) && pDeleteObject(bitmap));
    CHECK(pCloseThemeData(theme) == S_OK);
    CHECK(pGetThemeColor(theme, 1, 1, TMT_FILLCOLOR, &color) == E_HANDLE);

    open_file_fn openFile = (open_file_fn)(void *)GetProcAddress(u, MAKEINTRESOURCEA(2));
    close_file_fn closeFile = (close_file_fn)(void *)GetProcAddress(u, MAKEINTRESOURCEA(3));
    apply_fn apply = (apply_fn)(void *)GetProcAddress(u, MAKEINTRESOURCEA(4));
    defaults_fn defaults = (defaults_fn)(void *)GetProcAddress(u, MAKEINTRESOURCEA(7));
    enum_fn colors = (enum_fn)(void *)GetProcAddress(u, MAKEINTRESOURCEA(9));
    enum_fn sizes = (enum_fn)(void *)GetProcAddress(u, MAKEINTRESOURCEA(10));
    CHECK(openFile && closeFile && apply && defaults && colors && sizes);
    CHECK(!GetProcAddress(u, "OpenThemeFile") && !GetProcAddress(u, "EnumThemeColors"));
    WCHAR selectedColor[32], selectedSize[32], fields[3][MAX_PATH + 1];
    CHECK(defaults(path, selectedColor, 32, selectedSize, 32) == S_OK);
    CHECK(!wcscmp(selectedColor, L"Sky") && !wcscmp(selectedSize, L"Normal"));
    CHECK(colors(path, selectedSize, 0, fields[0]) == S_OK && !wcscmp(fields[0], selectedColor));
    CHECK(sizes(path, selectedColor, 0, fields[0]) == S_OK && !wcscmp(fields[0], selectedSize));
    CHECK(FAILED(sizes(path, selectedColor, 1, fields[0])));
    HANDLE style;
    CHECK(FAILED(openFile(path, L"absent", NULL, &style, 0)) && !style);
    CHECK(openFile(path, selectedColor, selectedSize, &style, 0) == S_OK && style);
    CHECK(pEnableTheming(FALSE) == S_OK && !pIsThemeActive());
    CHECK(apply(style, NULL, NULL) == S_OK && pIsThemeActive());
    CHECK(closeFile(style) == S_OK && closeFile(style) == E_HANDLE);
    CHECK(pGetCurrentThemeName(NULL, 0, selectedColor, 32, selectedSize, 32) == S_OK);
    CHECK(!wcscmp(selectedColor, L"Sky") && !wcscmp(selectedSize, L"Normal"));
    CHECK(apply(NULL, NULL, NULL) == S_OK && !pIsThemeActive());
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    HMODULE a = LoadLibraryW(L"advapi32.dll");
    CHECK(a);
    LOAD(a, RegCreateKeyExW);
    LOAD(a, RegSetValueExW);
    LOAD(a, RegOverridePredefKey);
    LOAD(a, RegCloseKey);
    LOAD(a, RegDeleteTreeW);
    WCHAR dirName[MAX_PATH], path[MAX_PATH];
    CHECK(GetTempPathW(MAX_PATH, dirName));
    CHECK(GetTempFileNameW(dirName, L"uxt", 0, path));
    CHECK(DeleteFileW(path));
    CHECK(CreateDirectoryW(path, NULL));
    WCHAR child[MAX_PATH], sample[MAX_PATH];
    const WCHAR suffix[] = L"\\Sky", filename[] = L"\\Sky.msstyles";
    size_t prefix = wcslen(path);
    CHECK(prefix + 18 < MAX_PATH);
    memcpy(child, path, prefix * sizeof(WCHAR));
    memcpy(child + prefix, suffix, sizeof(suffix));
    CHECK(CreateDirectoryW(child, NULL));
    memcpy(sample, child, (prefix + 4) * sizeof(WCHAR));
    memcpy(sample + prefix + 4, filename, sizeof(filename));
    CHECK(fixture(sample) == 0);
    /* Remap HKCU to a fresh, private volatile key for this process only. */
    const WCHAR keyName[] = L"UxThemeStyleProbe";
    const WCHAR subkey[] = L"Software\\Microsoft\\Windows\\CurrentVersion\\ThemeManager";
    HKEY root, key;
    DWORD created;
    CHECK(!pRegCreateKeyExW(HKEY_CURRENT_USER, keyName, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL,
                            &root, &created));
    CHECK(created == REG_CREATED_NEW_KEY);
    CHECK(!pRegCreateKeyExW(root, subkey, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL, &key, NULL));
    CHECK(!pRegSetValueExW(key, L"DllName", 0, REG_SZ, (BYTE *)sample, (DWORD)((wcslen(sample) + 1) * 2)));
    CHECK(!pRegSetValueExW(key, L"ThemeActive", 0, REG_SZ, (BYTE *)L"1", 4));
    CHECK(!pRegCloseKey(key));
    const WCHAR personalize[] = L"Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize";
    CHECK(
        !pRegCreateKeyExW(root, personalize, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL, &key, NULL));
    DWORD zero = 0, one = 1;
    CHECK(!pRegSetValueExW(key, L"AppsUseLightTheme", 0, REG_DWORD, (BYTE *)&zero, 4));
    CHECK(!pRegSetValueExW(key, L"SystemUsesLightTheme", 0, REG_DWORD, (BYTE *)&one, 4));
    CHECK(!pRegCloseKey(key));
    CHECK(!pRegOverridePredefKey(HKEY_CURRENT_USER, root));
    int rc = exercise(sample, path);
    CHECK(!pRegOverridePredefKey(HKEY_CURRENT_USER, NULL));
    CHECK(!pRegCloseKey(root));
    CHECK(!pRegDeleteTreeW(HKEY_CURRENT_USER, keyName));
    CHECK(DeleteFileW(sample));
    CHECK(RemoveDirectoryW(child));
    CHECK(RemoveDirectoryW(path));
    CHECK(rc == 0);
    puts("PASS uxtheme_style");
    return 0;
}
