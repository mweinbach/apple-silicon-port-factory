// Win64 guest test for verified uxtheme.dll ordinal-only theme pack routes:
// #14 RegisterDefaultTheme, #15 DumpLoadedThemeToTextFile, #17 OpenThemeFileFromData.
#undef _WIN32_WINNT
#include "check.h"

typedef HRESULT(WINAPI *open_file_fn)(LPCWSTR, LPCWSTR, LPCWSTR, HANDLE *, DWORD);
typedef HRESULT(WINAPI *close_file_fn)(HANDLE);
typedef HRESULT(WINAPI *apply_fn)(HANDLE, const char *, HWND);
typedef HRESULT(WINAPI *register_default_fn)(LPCWSTR, BOOL);
typedef HRESULT(WINAPI *dump_theme_fn)(HANDLE, LPCWSTR, BOOL, BOOL);
typedef HANDLE(WINAPI *open_data_from_file_fn)(HANDLE, HWND, LPCWSTR, DWORD);
typedef HRESULT(WINAPI *open_file_from_data_fn)(HANDLE, HANDLE *);
typedef HRESULT(WINAPI *close_theme_fn)(HANDLE);
typedef HRESULT(WINAPI *enable_theming_fn)(BOOL);
typedef BOOL(WINAPI *is_theme_active_fn)(void);
typedef HRESULT(WINAPI *get_current_theme_fn)(LPWSTR, int, LPWSTR, int, LPWSTR, int);
typedef HRESULT(WINAPI *get_theme_color_fn)(HANDLE, int, int, int, COLORREF *);

#define ORD(n) ((void *)GetProcAddress(ux, MAKEINTRESOURCEA(n)))
#define PRIVATE(n, name) CHECK(!GetProcAddress(ux, "#" #n) && !GetProcAddress(ux, #name))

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

static int read_text_file(LPCWSTR path, char *buf, DWORD cap, DWORD *out_len) {
    HANDLE f = CreateFileW(path, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(f != INVALID_HANDLE_VALUE);
    DWORD got = 0;
    CHECK(ReadFile(f, buf, cap - 1u, &got, NULL));
    CHECK(CloseHandle(f));
    buf[got] = '\0';
    *out_len = got;
    return 0;
}

static int exercise(LPCWSTR style_a, LPCWSTR style_b, LPCWSTR bad_file, LPCWSTR dump_file) {
    HMODULE ux = LoadLibraryW(L"uxtheme.dll");
    CHECK(ux && is_port_builtin(ux));

    open_file_fn open_file = ORD(2);
    close_file_fn close_file = ORD(3);
    apply_fn apply_theme = ORD(4);
    register_default_fn register_default = ORD(14);
    dump_theme_fn dump_theme = ORD(15);
    open_data_from_file_fn open_data_from_file = ORD(16);
    open_file_from_data_fn open_file_from_data = ORD(17);
    close_theme_fn close_theme = (void *)GetProcAddress(ux, "CloseThemeData");
    enable_theming_fn enable_theming = (void *)GetProcAddress(ux, "EnableTheming");
    is_theme_active_fn is_theme_active = (void *)GetProcAddress(ux, "IsThemeActive");
    get_current_theme_fn get_current_theme = (void *)GetProcAddress(ux, "GetCurrentThemeName");
    get_theme_color_fn get_theme_color = (void *)GetProcAddress(ux, "GetThemeColor");
    CHECK(open_file && close_file && apply_theme && register_default && dump_theme);
    CHECK(open_data_from_file && open_file_from_data && close_theme);
    CHECK(enable_theming && is_theme_active && get_current_theme && get_theme_color);

    PRIVATE(14, RegisterDefaultTheme);
    PRIVATE(15, DumpLoadedThemeToTextFile);
    PRIVATE(17, OpenThemeFileFromData);

    const WCHAR color_a[] = L"Sky\0";
    const WCHAR size_a[] = L"Normal\0";
    const WCHAR ini_a[] =
        L"[SysMetrics]\r\nCssName=AlphaSkin\r\n"
        L"[Button.Pushbutton]\r\nBgType=BorderFill\r\nFillColor=12 34 56\r\n";
    const WCHAR color_b[] = L"Forest\0";
    const WCHAR size_b[] = L"Compact\0";
    const WCHAR ini_b[] =
        L"[SysMetrics]\r\nCssName=BetaSkin\r\n"
        L"[Button.Pushbutton]\r\nBgType=BorderFill\r\nFillColor=77 88 99\r\n";
    CHECK(write_style_fixture(style_a, color_a, sizeof(color_a), size_a, sizeof(size_a), ini_a) == 0);
    CHECK(write_style_fixture(style_b, color_b, sizeof(color_b), size_b, sizeof(size_b), ini_b) == 0);

    // #17 OpenThemeFileFromData: negative, type separation, unaligned output, independent lifetime.
    HANDLE h_out = (HANDLE)0x55;
    CHECK(open_file_from_data(NULL, NULL) == E_POINTER);
    CHECK(open_file_from_data(NULL, &h_out) == E_HANDLE && h_out == NULL);

    HANDLE f1 = NULL;
    CHECK(open_file(style_a, NULL, NULL, &f1, 0) == S_OK && f1 != NULL);
    h_out = (HANDLE)0x77;
    CHECK(open_file_from_data(f1, &h_out) == E_HANDLE && h_out == NULL);

    HANDLE t1 = open_data_from_file(f1, NULL, L"Button", 0);
    CHECK(t1 != NULL && close_file(f1) == S_OK);

    BYTE raw[sizeof(HANDLE) + 2];
    memset(raw, 0x5a, sizeof(raw));
    CHECK(open_file_from_data(t1, (HANDLE *)(raw + 1)) == S_OK);
    CHECK(raw[0] == 0x5a && raw[sizeof(raw) - 1] == 0x5a);
    HANDLE f2 = NULL;
    memcpy(&f2, raw + 1, sizeof(f2));
    CHECK(f2 != NULL && f2 != f1);

    CHECK(close_theme(t1) == S_OK);
    h_out = (HANDLE)0x33;
    CHECK(open_file_from_data(t1, &h_out) == E_HANDLE && h_out == NULL);

    HANDLE t2 = open_data_from_file(f2, NULL, L"Button", 0);
    CHECK(t2 != NULL);
    COLORREF clr = 0;
    CHECK(get_theme_color(t2, 1, 0, 3802, &clr) == S_OK && clr == RGB(12, 34, 56));

    // #15 DumpLoadedThemeToTextFile: negative checks + all 4 (fPacked, fFullInfo) modes.
    CHECK(dump_theme(NULL, dump_file, FALSE, FALSE) == E_HANDLE);
    CHECK(dump_theme(t2, dump_file, FALSE, TRUE) == E_HANDLE);
    CHECK(dump_theme(f2, NULL, FALSE, FALSE) == E_POINTER);
    CHECK(dump_theme(f2, L"", FALSE, FALSE) == E_INVALIDARG);
    CHECK(close_theme(t2) == S_OK);

    char unpacked_summary[2048], unpacked_full[2048], packed_summary[2048], packed_full[2048];
    DWORD len_us = 0, len_uf = 0, len_ps = 0, len_pf = 0;

    CHECK(dump_theme(f2, dump_file, FALSE, FALSE) == S_OK);
    CHECK(read_text_file(dump_file, unpacked_summary, sizeof(unpacked_summary), &len_us) == 0);
    CHECK(strstr(unpacked_summary, "[Theme]\r\n") != NULL);
    CHECK(strstr(unpacked_summary, "Color=Sky\r\nSize=Normal\r\n") != NULL);
    CHECK(strstr(unpacked_summary, "[Classes]\r\n") != NULL);
    CHECK(strstr(unpacked_summary, "BUTTON=") != NULL);
    CHECK(strstr(unpacked_summary, "[SysMetrics]") == NULL);
    CHECK(strstr(unpacked_summary, "12 34 56") == NULL);

    CHECK(dump_theme(f2, dump_file, FALSE, TRUE) == S_OK);
    CHECK(read_text_file(dump_file, unpacked_full, sizeof(unpacked_full), &len_uf) == 0);
    CHECK(strstr(unpacked_full, "[SysMetrics]\r\n") != NULL);
    CHECK(strstr(unpacked_full, "1401=AlphaSkin\r\n") != NULL);
    CHECK(strstr(unpacked_full, "[BUTTON:1:0]\r\n") != NULL);
    CHECK(strstr(unpacked_full, "3802=12 34 56\r\n") != NULL);
    CHECK(len_uf > len_us);

    CHECK(dump_theme(f2, dump_file, TRUE, FALSE) == S_OK);
    CHECK(read_text_file(dump_file, packed_summary, sizeof(packed_summary), &len_ps) == 0);
    CHECK(strncmp(packed_summary, "Theme|", 6) == 0);
    CHECK(strstr(packed_summary, "|Color=Sky|Size=Normal|") != NULL);
    CHECK(strstr(packed_summary, "Classes|") != NULL);
    CHECK(len_ps < len_us);

    CHECK(dump_theme(f2, dump_file, TRUE, TRUE) == S_OK);
    CHECK(read_text_file(dump_file, packed_full, sizeof(packed_full), &len_pf) == 0);
    CHECK(strstr(packed_full, "SysMetrics|") != NULL);
    CHECK(strstr(packed_full, "1401=AlphaSkin") != NULL);
    CHECK(strstr(packed_full, "BUTTON:1:0|") != NULL);
    CHECK(strstr(packed_full, "3802=12 34 56") != NULL);
    CHECK(len_pf < len_uf && len_pf > len_ps);

    CHECK(close_file(f2) == S_OK && close_file(f2) == E_HANDLE);
    CHECK(dump_theme(f2, dump_file, FALSE, FALSE) == E_HANDLE);

    // #14 RegisterDefaultTheme: negative checks, initial register, fOverride=FALSE preserve, fOverride=TRUE replace.
    CHECK(register_default(NULL, FALSE) == E_POINTER);
    CHECK(FAILED(register_default(L"", TRUE)));
    CHECK(FAILED(register_default(bad_file, TRUE)));

    CHECK(apply_theme(NULL, NULL, NULL) == S_OK);
    CHECK(!is_theme_active());

    CHECK(register_default(style_a, FALSE) == S_OK);
    CHECK(!is_theme_active());
    CHECK(enable_theming(TRUE) == S_OK && is_theme_active());

    WCHAR name[MAX_PATH], color[64], size[64];
    CHECK(get_current_theme(name, MAX_PATH, color, 64, size, 64) == S_OK);
    CHECK(!wcscmp(color, L"Sky") && !wcscmp(size, L"Normal"));

    // fOverride=FALSE must preserve style_a when already registered.
    CHECK(register_default(style_b, FALSE) == S_OK);
    CHECK(get_current_theme(name, MAX_PATH, color, 64, size, 64) == S_OK);
    CHECK(!wcscmp(color, L"Sky") && !wcscmp(size, L"Normal"));

    // fOverride=TRUE replaces the default and refreshes the active theme cache.
    CHECK(register_default(style_b, TRUE) == S_OK);
    CHECK(is_theme_active());
    CHECK(get_current_theme(name, MAX_PATH, color, 64, size, 64) == S_OK);
    CHECK(!wcscmp(color, L"Forest") && !wcscmp(size, L"Compact"));

    CHECK(apply_theme(NULL, NULL, NULL) == S_OK);
    CHECK(!is_theme_active());
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    WCHAR tmp[MAX_PATH], style_a[MAX_PATH], style_b[MAX_PATH], bad_file[MAX_PATH], dump_file[MAX_PATH];
    CHECK(GetTempPathW(MAX_PATH, tmp));
    CHECK(GetTempFileNameW(tmp, L"uxa", 0, style_a));
    CHECK(GetTempFileNameW(tmp, L"uxb", 0, style_b));
    CHECK(GetTempFileNameW(tmp, L"uxx", 0, bad_file));
    CHECK(GetTempFileNameW(tmp, L"uxd", 0, dump_file));

    int rc = exercise(style_a, style_b, bad_file, dump_file);
    CHECK(DeleteFileW(style_a));
    CHECK(DeleteFileW(style_b));
    CHECK(DeleteFileW(bad_file));
    CHECK(DeleteFileW(dump_file));
    CHECK(rc == 0);
    puts("PASS zero_themepack");
    return 0;
}
