// Win64 dynamic guest test for historical retail uxtheme.dll ordinal-only
// (-noname) exports:
//   #18 GetThemeSysSize96
//   #19 GetThemeSysFont96
//   #31 InitUserTheme
//   #32 InitUserRegistry
//   #36 RefreshThemeForTS
//   #63 MarkSection (Wine 12 uxtheme.spec: MarkSelection)
#undef _WIN32_WINNT
#include "check.h"

typedef HRESULT(WINAPI *open_file_fn)(LPCWSTR, LPCWSTR, LPCWSTR, HANDLE *, DWORD);
typedef HRESULT(WINAPI *close_file_fn)(HANDLE);
typedef HRESULT(WINAPI *apply_fn)(HANDLE, const char *, HWND);
typedef HANDLE(WINAPI *open_for_dpi_fn)(HWND, LPCWSTR, UINT);
typedef HRESULT(WINAPI *close_theme_fn)(HANDLE);
typedef BOOL(WINAPI *is_theme_active_fn)(void);
typedef HRESULT(WINAPI *get_current_theme_fn)(LPWSTR, int, LPWSTR, int, LPWSTR, int);
typedef HRESULT(WINAPI *get_sys_font_fn)(HANDLE, int, LOGFONTW *);

typedef int(WINAPI *get_sys_size96_fn)(HANDLE, int);
typedef HRESULT(WINAPI *get_sys_font96_fn)(HANDLE, int, LOGFONTW *);
typedef HRESULT(WINAPI *init_user_theme_fn)(BOOL);
typedef HRESULT(WINAPI *init_user_registry_fn)(void);
typedef HRESULT(WINAPI *refresh_ts_fn)(void);
typedef void(WINAPI *mark_section_fn)(HANDLE, DWORD, DWORD);

typedef LONG(WINAPI *reg_create_fn)(HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, LPSECURITY_ATTRIBUTES, PHKEY, LPDWORD);
typedef LONG(WINAPI *reg_open_fn)(HKEY, LPCWSTR, DWORD, REGSAM, PHKEY);
typedef LONG(WINAPI *reg_set_fn)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LONG(WINAPI *reg_query_fn)(HKEY, LPCWSTR, LPDWORD, LPDWORD, LPBYTE, LPDWORD);
typedef LONG(WINAPI *reg_del_val_fn)(HKEY, LPCWSTR);
typedef LONG(WINAPI *reg_close_fn)(HKEY);

#define ORD(m, n) ((void *)GetProcAddress((m), MAKEINTRESOURCEA(n)))
#define SYM(m, name) ((void *)GetProcAddress((m), #name))
#define PRIVATE(m, n, name) CHECK(!GetProcAddress((m), "#" #n) && !GetProcAddress((m), #name))

static const WCHAR kThemeManager[] = L"Software\\Microsoft\\Windows\\CurrentVersion\\ThemeManager";
static const WCHAR kPoliciesSystem[] = L"Software\\Microsoft\\Windows\\CurrentVersion\\Policies\\System";

static void put32(BYTE *base, DWORD off, DWORD value) {
    memcpy(base + off, &value, 4);
}

static DWORD add_name(BYTE *dir, DWORD *cursor, LPCWSTR text) {
    DWORD start = *cursor;
    DWORD len = (DWORD)wcslen(text);
    put32(dir, start, len);
    memcpy(dir + start + 2, text, len * 2);
    *cursor = (start + 2 + len * 2 + 3) & ~3u;
    return start | 0x80000000u;
}

static void add_resource(
    BYTE *dir,
    DWORD *cursor,
    int index,
    LPCWSTR kind,
    LPCWSTR entry,
    const void *bytes,
    DWORD size
) {
    DWORD type = add_name(dir, cursor, kind);
    DWORD id = entry ? add_name(dir, cursor, entry) : 1u;
    DWORD node = *cursor;
    DWORD lang = node + 24u;
    put32(dir, 16u + (DWORD)index * 8u, type);
    put32(dir, 20u + (DWORD)index * 8u, node | 0x80000000u);
    put32(dir, node + 12u, entry ? 1u : 0x10000u);
    put32(dir, node + 16u, id);
    put32(dir, node + 20u, lang | 0x80000000u);
    put32(dir, lang + 12u, 0x10000u);
    put32(dir, lang + 20u, lang + 24u);
    put32(dir, lang + 24u, 0x1000u + lang + 40u);
    put32(dir, lang + 28u, size);
    memcpy(dir + lang + 40u, bytes, size);
    *cursor = lang + 40u + ((size + 3u) & ~3u);
}

static int write_style_fixture(
    LPCWSTR path,
    const WCHAR *color_list,
    DWORD color_bytes,
    const WCHAR *size_list,
    DWORD size_bytes,
    LPCWSTR ini_text
) {
    static ULONGLONG image[0x2000 / 8];
    memset(image, 0, sizeof(image));
    BYTE *bytes = (BYTE *)image;
    BYTE *dir = bytes + 0x1000;
    DWORD cursor = 16u + 5u * 8u;

    IMAGE_DOS_HEADER *dos = (IMAGE_DOS_HEADER *)bytes;
    dos->e_magic = IMAGE_DOS_SIGNATURE;
    dos->e_lfanew = 0x80;
    IMAGE_NT_HEADERS64 *nt = (IMAGE_NT_HEADERS64 *)(bytes + dos->e_lfanew);
    nt->Signature = IMAGE_NT_SIGNATURE;
    nt->FileHeader.Machine = IMAGE_FILE_MACHINE_AMD64;
    nt->FileHeader.Characteristics =
        IMAGE_FILE_EXECUTABLE_IMAGE | IMAGE_FILE_DLL | IMAGE_FILE_LARGE_ADDRESS_AWARE;
    nt->FileHeader.NumberOfSections = 1;
    nt->FileHeader.SizeOfOptionalHeader = sizeof(nt->OptionalHeader);

    IMAGE_OPTIONAL_HEADER64 *opt = &nt->OptionalHeader;
    opt->Magic = IMAGE_NT_OPTIONAL_HDR64_MAGIC;
    opt->ImageBase = 0x180000000ULL;
    opt->SectionAlignment = 0x1000;
    opt->FileAlignment = opt->SizeOfHeaders = 0x200;
    opt->SizeOfImage = sizeof(image);
    opt->SizeOfInitializedData = 0x1000;
    opt->MajorOperatingSystemVersion = opt->MajorSubsystemVersion = 6;
    opt->Subsystem = IMAGE_SUBSYSTEM_WINDOWS_GUI;
    opt->NumberOfRvaAndSizes = IMAGE_NUMBEROF_DIRECTORY_ENTRIES;
    opt->DataDirectory[IMAGE_DIRECTORY_ENTRY_RESOURCE].VirtualAddress = 0x1000;
    opt->DataDirectory[IMAGE_DIRECTORY_ENTRY_RESOURCE].Size = 0x1000;

    IMAGE_SECTION_HEADER *sec = IMAGE_FIRST_SECTION(nt);
    memcpy(sec->Name, ".rsrc", 5);
    sec->VirtualAddress = sec->PointerToRawData = sec->SizeOfRawData = sec->Misc.VirtualSize = 0x1000;
    sec->Characteristics = IMAGE_SCN_CNT_INITIALIZED_DATA | IMAGE_SCN_MEM_READ;

    const WORD version = 3;
    const WCHAR names[] = L"STYLE_INI\0";
    DWORD ini_bytes = (DWORD)((wcslen(ini_text) + 1u) * sizeof(WCHAR));
    put32(dir, 12u, 5u);
    add_resource(dir, &cursor, 0, L"COLORNAMES", NULL, color_list, color_bytes);
    add_resource(dir, &cursor, 1, L"FILERESNAMES", NULL, names, sizeof(names));
    add_resource(dir, &cursor, 2, L"PACKTHEM_VERSION", NULL, &version, sizeof(version));
    add_resource(dir, &cursor, 3, L"SIZENAMES", NULL, size_list, size_bytes);
    add_resource(dir, &cursor, 4, L"TEXTFILE", L"STYLE_INI", ini_text, ini_bytes);
    CHECK(cursor <= 0x1000u);

    HANDLE f = CreateFileW(path, GENERIC_WRITE, 0, NULL, CREATE_ALWAYS, FILE_ATTRIBUTE_NORMAL, NULL);
    DWORD written = 0;
    CHECK(f != INVALID_HANDLE_VALUE && WriteFile(f, image, sizeof(image), &written, NULL));
    CHECK(CloseHandle(f) && written == sizeof(image));
    return 0;
}

static void reg_set_sz(reg_set_fn reg_set, HKEY k, LPCWSTR name, DWORD ty, LPCWSTR val) {
    DWORD cb = (DWORD)((wcslen(val) + 1u) * sizeof(WCHAR));
    reg_set(k, name, 0, ty, (const BYTE *)val, cb);
}

static void clear_tm_values(
    reg_open_fn reg_open,
    reg_del_val_fn reg_del_val,
    reg_close_fn reg_close,
    HKEY root
) {
    HKEY k = NULL;
    if (reg_open(root, kThemeManager, 0, KEY_READ | KEY_WRITE, &k) == ERROR_SUCCESS) {
        static const LPCWSTR vals[] = {
            L"LMVersion", L"LMOverRide", L"DllName", L"ColorName",
            L"SizeName", L"ThemeActive", L"LoadedBefore"
        };
        for (size_t i = 0; i < sizeof(vals) / sizeof(vals[0]); ++i) {
            reg_del_val(k, vals[i]);
        }
        reg_close(k);
    }
}

static int exercise(LPCWSTR style_a, LPCWSTR style_b) {
    HMODULE ux = LoadLibraryW(L"uxtheme.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(ux && adv);

    // All 6 historical slots are ordinal-only (-noname).
    PRIVATE(ux, 18, GetThemeSysSize96);
    PRIVATE(ux, 19, GetThemeSysFont96);
    PRIVATE(ux, 31, InitUserTheme);
    PRIVATE(ux, 32, InitUserRegistry);
    PRIVATE(ux, 36, RefreshThemeForTS);
    PRIVATE(ux, 63, MarkSelection);
    CHECK(!GetProcAddress(ux, "MarkSection"));

    open_file_fn open_file = (open_file_fn)ORD(ux, 2);
    close_file_fn close_file = (close_file_fn)ORD(ux, 3);
    apply_fn apply_theme = (apply_fn)ORD(ux, 4);
    get_sys_size96_fn get_size96 = (get_sys_size96_fn)ORD(ux, 18);
    get_sys_font96_fn get_font96 = (get_sys_font96_fn)ORD(ux, 19);
    init_user_theme_fn init_user_theme = (init_user_theme_fn)ORD(ux, 31);
    init_user_registry_fn init_user_registry = (init_user_registry_fn)ORD(ux, 32);
    refresh_ts_fn refresh_ts = (refresh_ts_fn)ORD(ux, 36);
    mark_section_fn mark_section = (mark_section_fn)ORD(ux, 63);

    open_for_dpi_fn open_for_dpi = (open_for_dpi_fn)SYM(ux, OpenThemeDataForDpi);
    close_theme_fn close_theme = (close_theme_fn)SYM(ux, CloseThemeData);
    is_theme_active_fn is_theme_active = (is_theme_active_fn)SYM(ux, IsThemeActive);
    get_current_theme_fn get_current_theme = (get_current_theme_fn)SYM(ux, GetCurrentThemeName);
    get_sys_font_fn get_sys_font = (get_sys_font_fn)SYM(ux, GetThemeSysFont);

    CHECK(open_file && close_file && apply_theme && open_for_dpi && close_theme);
    CHECK(is_theme_active && get_current_theme && get_sys_font);
    CHECK(get_size96 && get_font96 && init_user_theme && init_user_registry && refresh_ts && mark_section);

    reg_create_fn reg_create = (reg_create_fn)SYM(adv, RegCreateKeyExW);
    reg_open_fn reg_open = (reg_open_fn)SYM(adv, RegOpenKeyExW);
    reg_set_fn reg_set = (reg_set_fn)SYM(adv, RegSetValueExW);
    reg_query_fn reg_query = (reg_query_fn)SYM(adv, RegQueryValueExW);
    reg_del_val_fn reg_del_val = (reg_del_val_fn)SYM(adv, RegDeleteValueW);
    reg_close_fn reg_close = (reg_close_fn)SYM(adv, RegCloseKey);
    CHECK(reg_create && reg_open && reg_set && reg_query && reg_del_val && reg_close);

    const WCHAR color_a[] = L"Ocean\0";
    const WCHAR size_a[] = L"Normal\0";
    const WCHAR ini_a[] =
        L"[SysMetrics]\r\n"
        L"SizingBorderWidth=4\r\n"
        L"ScrollbarWidth=19\r\n"
        L"CaptionBarHeight=27\r\n"
        L"CaptionFont=Segoe UI, 12, Bold\r\n"
        L"IconTitleFont=Tahoma, 9, Italic\r\n"
        L"[Window.Caption]\r\nBgType=BorderFill\r\nFillColor=12 34 56\r\n";

    const WCHAR color_b[] = L"Amber\0";
    const WCHAR size_b[] = L"Large\0";
    const WCHAR ini_b[] =
        L"[SysMetrics]\r\nCaptionBarHeight=33\r\n"
        L"[Window.Caption]\r\nBgType=BorderFill\r\nFillColor=77 88 99\r\n";

    CHECK(write_style_fixture(style_a, color_a, sizeof(color_a), size_a, sizeof(size_a), ini_a) == 0);
    CHECK(write_style_fixture(style_b, color_b, sizeof(color_b), size_b, sizeof(size_b), ini_b) == 0);

    // 1. #18 GetThemeSysSize96 & #19 GetThemeSysFont96.
    HANDLE f1 = NULL;
    CHECK(open_file(style_a, NULL, NULL, &f1, 0) == S_OK && f1 != NULL);
    CHECK(apply_theme(f1, NULL, NULL) == S_OK);
    CHECK(close_file(f1) == S_OK);

    SetLastError(0x1111);
    CHECK(get_size96(NULL, 31) == 0 && GetLastError() == (DWORD)E_HANDLE);
    CHECK(get_size96((HANDLE)(uintptr_t)0xdeadbeefULL, 31) == 0 && GetLastError() == (DWORD)E_HANDLE);

    HANDLE h192 = open_for_dpi(NULL, L"Window", 192);
    CHECK(h192 != NULL);

    CHECK(get_size96(h192, 32) == 4 && GetLastError() == 0);
    CHECK(get_size96(h192, 33) == 4 && GetLastError() == 0);
    CHECK(get_size96(h192, 2) == 19 && GetLastError() == 0);
    CHECK(get_size96(h192, 31) == 27 && GetLastError() == 0);
    CHECK(get_size96(h192, 999) == 0 && GetLastError() == (DWORD)E_INVALIDARG);

    // Validation order for #19: E_HANDLE -> E_POINTER -> E_INVALIDARG.
    BYTE lf_backing[sizeof(LOGFONTW) + 2];
    memset(lf_backing, 0x5a, sizeof(lf_backing));
    CHECK(get_font96(NULL, 801, NULL) == E_HANDLE);
    CHECK(get_font96(h192, 801, NULL) == E_POINTER);
    CHECK(get_font96(h192, 801, (LOGFONTW *)(uintptr_t)0x1000) == E_POINTER);
    CHECK(get_font96(h192, 800, (LOGFONTW *)(lf_backing + 1)) == E_INVALIDARG);
    CHECK(get_font96(h192, 807, (LOGFONTW *)(lf_backing + 1)) == E_INVALIDARG);

    LOGFONTW lf192;
    memset(&lf192, 0, sizeof(lf192));
    CHECK(get_sys_font(h192, 801, &lf192) == S_OK && lf192.lfHeight == -32);

    // Unaligned (+1) output buffer receives 96-DPI height (-16) without clobbering guards.
    CHECK(get_font96(h192, 801, (LOGFONTW *)(lf_backing + 1)) == S_OK);
    CHECK(lf_backing[0] == 0x5a && lf_backing[sizeof(lf_backing) - 1] == 0x5a);
    LOGFONTW lf96;
    memcpy(&lf96, lf_backing + 1, sizeof(lf96));
    CHECK(lf96.lfHeight == -16 && lf96.lfWeight == 700 && wcscmp(lf96.lfFaceName, L"Segoe UI") == 0);

    // Fallback to 96-DPI system font when [SysMetrics] omits TMT_MENUFONT (803).
    LOGFONTW lf_menu;
    memset(&lf_menu, 0, sizeof(lf_menu));
    CHECK(get_font96(h192, 803, &lf_menu) == S_OK && lf_menu.lfHeight != 0);

    CHECK(close_theme(h192) == S_OK);
    CHECK(get_size96(h192, 31) == 0 && GetLastError() == (DWORD)E_HANDLE);
    CHECK(get_font96(h192, 801, &lf96) == E_HANDLE);

    // 2. #32 InitUserRegistry, #31 InitUserTheme, #36 RefreshThemeForTS.
    CHECK(apply_theme(NULL, NULL, NULL) == S_OK);
    clear_tm_values(reg_open, reg_del_val, reg_close, HKEY_LOCAL_MACHINE);
    clear_tm_values(reg_open, reg_del_val, reg_close, HKEY_CURRENT_USER);
    {
        HKEY pk = NULL;
        if (reg_open(HKEY_CURRENT_USER, kPoliciesSystem, 0, KEY_READ | KEY_WRITE, &pk) == ERROR_SUCCESS) {
            reg_del_val(pk, L"SetVisualStyle");
            reg_close(pk);
        }
    }

    HKEY hklm = NULL, hkcu = NULL;
    CHECK(reg_create(HKEY_LOCAL_MACHINE, kThemeManager, 0, NULL, 0, KEY_READ | KEY_WRITE, NULL, &hklm, NULL) == ERROR_SUCCESS);
    reg_set_sz(reg_set, hklm, L"LMVersion", REG_SZ, L"103");
    reg_set_sz(reg_set, hklm, L"LMOverRide", REG_SZ, L"1");
    reg_set_sz(reg_set, hklm, L"DllName", REG_SZ, style_a);
    reg_set_sz(reg_set, hklm, L"ThemeActive", REG_SZ, L"1");
    reg_set_sz(reg_set, hklm, L"LoadedBefore", REG_SZ, L"0");
    reg_close(hklm);

    CHECK(reg_create(HKEY_CURRENT_USER, kThemeManager, 0, NULL, 0, KEY_READ | KEY_WRITE, NULL, &hkcu, NULL) == ERROR_SUCCESS);
    reg_set_sz(reg_set, hkcu, L"LMVersion", REG_SZ, L"100");
    reg_set_sz(reg_set, hkcu, L"ColorName", REG_SZ, L"Stale");
    reg_set_sz(reg_set, hkcu, L"SizeName", REG_SZ, L"Stale");
    reg_close(hkcu);

    CHECK(init_user_registry() == S_OK);

    // Verify HKCU received DllName (REG_EXPAND_SZ), LMVersion=103, LoadedBefore=0;
    // LMOverRide skipped; ColorName/SizeName deleted; HKLM LoadedBefore flipped to 1.
    CHECK(reg_open(HKEY_CURRENT_USER, kThemeManager, 0, KEY_READ, &hkcu) == ERROR_SUCCESS);
    WCHAR qbuf[MAX_PATH];
    DWORD qty = 0, qcb = sizeof(qbuf);
    CHECK(reg_query(hkcu, L"DllName", NULL, &qty, (LPBYTE)qbuf, &qcb) == ERROR_SUCCESS);
    CHECK(qty == REG_EXPAND_SZ && _wcsicmp(qbuf, style_a) == 0);
    qcb = sizeof(qbuf);
    CHECK(reg_query(hkcu, L"LMVersion", NULL, &qty, (LPBYTE)qbuf, &qcb) == ERROR_SUCCESS);
    CHECK(wcscmp(qbuf, L"103") == 0);
    qcb = sizeof(qbuf);
    CHECK(reg_query(hkcu, L"LoadedBefore", NULL, &qty, (LPBYTE)qbuf, &qcb) == ERROR_SUCCESS);
    CHECK(wcscmp(qbuf, L"0") == 0);
    qcb = sizeof(qbuf);
    CHECK(reg_query(hkcu, L"LMOverRide", NULL, &qty, (LPBYTE)qbuf, &qcb) != ERROR_SUCCESS);
    qcb = sizeof(qbuf);
    CHECK(reg_query(hkcu, L"ColorName", NULL, &qty, (LPBYTE)qbuf, &qcb) != ERROR_SUCCESS);
    reg_close(hkcu);

    CHECK(reg_open(HKEY_LOCAL_MACHINE, kThemeManager, 0, KEY_READ, &hklm) == ERROR_SUCCESS);
    qcb = sizeof(qbuf);
    CHECK(reg_query(hklm, L"LoadedBefore", NULL, &qty, (LPBYTE)qbuf, &qcb) == ERROR_SUCCESS);
    CHECK(wcscmp(qbuf, L"1") == 0);
    reg_close(hklm);

    // #31 InitUserTheme(TRUE) with no policy leaves LoadedBefore=0 untouched.
    CHECK(init_user_theme(TRUE) == S_OK);
    CHECK(reg_open(HKEY_CURRENT_USER, kThemeManager, 0, KEY_READ, &hkcu) == ERROR_SUCCESS);
    qcb = sizeof(qbuf);
    CHECK(reg_query(hkcu, L"LoadedBefore", NULL, &qty, (LPBYTE)qbuf, &qcb) == ERROR_SUCCESS);
    CHECK(wcscmp(qbuf, L"0") == 0);
    reg_close(hkcu);

    // #31 InitUserTheme(FALSE) applies style_a and writes ColorName=Ocean, LoadedBefore=1.
    CHECK(init_user_theme(FALSE) == S_OK);
    CHECK(is_theme_active());
    WCHAR cur_file[MAX_PATH], cur_color[64], cur_size[64];
    CHECK(get_current_theme(cur_file, MAX_PATH, cur_color, 64, cur_size, 64) == S_OK);
    CHECK(wcscmp(cur_color, L"Ocean") == 0 && wcscmp(cur_size, L"Normal") == 0);

    // Policy SetVisualStyle forces style_b even with fPolicyCheckOnly=TRUE.
    HKEY pol = NULL;
    CHECK(reg_create(HKEY_CURRENT_USER, kPoliciesSystem, 0, NULL, 0, KEY_READ | KEY_WRITE, NULL, &pol, NULL) == ERROR_SUCCESS);
    reg_set_sz(reg_set, pol, L"SetVisualStyle", REG_SZ, style_b);
    reg_close(pol);

    CHECK(init_user_theme(TRUE) == S_OK);
    CHECK(is_theme_active());
    CHECK(get_current_theme(cur_file, MAX_PATH, cur_color, 64, cur_size, 64) == S_OK);
    CHECK(wcscmp(cur_color, L"Amber") == 0 && wcscmp(cur_size, L"Large") == 0);

    // Empty SetVisualStyle policy disables theming via #36 RefreshThemeForTS.
    CHECK(reg_open(HKEY_CURRENT_USER, kPoliciesSystem, 0, KEY_READ | KEY_WRITE, &pol) == ERROR_SUCCESS);
    reg_set_sz(reg_set, pol, L"SetVisualStyle", REG_SZ, L"");
    reg_close(pol);
    CHECK(refresh_ts() == S_OK);
    CHECK(!is_theme_active());

    // Clean up policy & ThemeManager keys.
    if (reg_open(HKEY_CURRENT_USER, kPoliciesSystem, 0, KEY_READ | KEY_WRITE, &pol) == ERROR_SUCCESS) {
        reg_del_val(pol, L"SetVisualStyle");
        reg_close(pol);
    }
    clear_tm_values(reg_open, reg_del_val, reg_close, HKEY_LOCAL_MACHINE);
    clear_tm_values(reg_open, reg_del_val, reg_close, HKEY_CURRENT_USER);
    CHECK(apply_theme(NULL, NULL, NULL) == S_OK);

    // 3. #63 MarkSection (BEGINTHM v6 section header flag clearing).
    mark_section(NULL, 0, 4);
    mark_section(INVALID_HANDLE_VALUE, 0, 4);

    HANDLE hmap = CreateFileMappingW(INVALID_HANDLE_VALUE, NULL, PAGE_READWRITE, 0, 4096, NULL);
    CHECK(hmap != NULL);
    BYTE *view = (BYTE *)MapViewOfFile(hmap, FILE_MAP_WRITE, 0, 0, 0);
    CHECK(view != NULL);

    memcpy(view, "BEGINTHM", 8);
    put32(view, 8, 0x00010006u);
    put32(view, 12, 0x7u);

    // Non-4 dwRemoveFlags leaves flags untouched.
    mark_section(hmap, 0, 1);
    DWORD flags = 0;
    memcpy(&flags, view + 12, 4);
    CHECK(flags == 0x7u);

    // dwRemoveFlags == 4 clears bit 2 (SECTION_HASSTOCKOBJECTS) only.
    mark_section(hmap, 0, 4);
    memcpy(&flags, view + 12, 4);
    CHECK(flags == 0x3u);

    // Wrong version or wrong signature leaves flags untouched.
    put32(view, 8, 0x00010005u);
    put32(view, 12, 0x7u);
    mark_section(hmap, 0, 4);
    memcpy(&flags, view + 12, 4);
    CHECK(flags == 0x7u);

    memcpy(view, "NOTTHEME", 8);
    put32(view, 8, 0x00010006u);
    put32(view, 12, 0x7u);
    mark_section(hmap, 0, 4);
    memcpy(&flags, view + 12, 4);
    CHECK(flags == 0x7u);

    CHECK(UnmapViewOfFile(view));
    CHECK(CloseHandle(hmap));
    return 0;
}

int main(void) {
    WCHAR tmp[MAX_PATH], style_a[MAX_PATH], style_b[MAX_PATH];
    CHECK(GetTempPathW(MAX_PATH, tmp));
    CHECK(GetTempFileNameW(tmp, L"t7a", 0, style_a));
    CHECK(GetTempFileNameW(tmp, L"t7b", 0, style_b));

    int rc = exercise(style_a, style_b);
    CHECK(DeleteFileW(style_a));
    CHECK(DeleteFileW(style_b));
    CHECK(rc == 0);
    puts("PASS zero_theme71");
    return 0;
}
