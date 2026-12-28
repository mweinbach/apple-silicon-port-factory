// Construct a data-only v3 visual style with both memory and disk STREAM references.
#undef _WIN32_WINNT
#include "check.h"

typedef HANDLE(WINAPI *open_nc_fn)(HWND, LPCWSTR);
typedef HRESULT(WINAPI *preview_fn)(HDC, DWORD, RECT *, LPCWSTR, LPCWSTR, LPCWSTR, NONCLIENTMETRICSW *, COLORREF *);
typedef HRESULT(WINAPI *verify_fn)(LPCWSTR);
typedef HRESULT(WINAPI *open_fn)(LPCWSTR, LPCWSTR, LPCWSTR, HANDLE *, DWORD);
typedef HANDLE(WINAPI *from_fn)(HANDLE, HWND, LPCWSTR, DWORD);
typedef HRESULT(WINAPI *close_fn)(HANDLE);
typedef HRESULT(WINAPI *stream_fn)(HANDLE, int, int, int, void **, DWORD *, HINSTANCE);
static const BYTE payload[] = {1, 0, 2, 0x80, 0xff};
static ULONGLONG image[0x2000 / 8];
static BYTE *dir = (BYTE *)image + 0x1000;
static DWORD cursor = 16 + 6 * 8;

static void put(DWORD off, DWORD dword) { memcpy(dir + off, &dword, 4); }
static DWORD name(LPCWSTR text) {
    DWORD start = cursor, n = (DWORD)wcslen(text);
    put(start, n);
    memcpy(dir + start + 2, text, n * 2);
    cursor = (cursor + 2 + n * 2 + 3) & ~3u;
    return start | 0x80000000;
}
static void resource(int i, LPCWSTR kind, LPCWSTR entry, const void *bytes, DWORD size) {
    DWORD type = name(kind), id = entry ? name(entry) : 1;
    DWORD node = cursor, lang = node + 24;
    put(16 + i * 8, type);
    put(20 + i * 8, node | 0x80000000);
    put(node + 12, entry ? 1 : 0x10000);
    put(node + 16, id);
    put(node + 20, lang | 0x80000000);
    put(lang + 12, 0x10000);
    put(lang + 20, lang + 24);
    put(lang + 24, 0x1000 + lang + 40);
    put(lang + 28, size);
    memcpy(dir + lang + 40, bytes, size);
    cursor += 64 + ((size + 3) & ~3u);
}
static int fixture(LPCWSTR path) {
    IMAGE_DOS_HEADER *dos = (void *)image;
    dos->e_magic = IMAGE_DOS_SIGNATURE;
    dos->e_lfanew = 0x80;
    IMAGE_NT_HEADERS64 *nt = (void *)((BYTE *)image + dos->e_lfanew);
    nt->Signature = IMAGE_NT_SIGNATURE;
    nt->FileHeader.Machine = IMAGE_FILE_MACHINE_AMD64;
    nt->FileHeader.Characteristics = IMAGE_FILE_EXECUTABLE_IMAGE | IMAGE_FILE_DLL | IMAGE_FILE_LARGE_ADDRESS_AWARE;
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
    IMAGE_SECTION_HEADER *r = IMAGE_FIRST_SECTION(nt);
    memcpy(r->Name, ".rsrc", 5);
    r->VirtualAddress = r->PointerToRawData = r->SizeOfRawData = r->Misc.VirtualSize = 0x1000;
    r->Characteristics = IMAGE_SCN_CNT_INITIALIZED_DATA | IMAGE_SCN_MEM_READ;

    const WORD version = 3;
    const WCHAR color[] = L"Sky\0", size[] = L"Normal\0", names[] = L"BUTTON_INI\0";
    const WCHAR ini[] = L"[Button]\r\nStream=1\r\n[Button.Pushbutton]\r\nAtlasImage=#1\r\n"
        L"[SysMetrics]\r\nWindow=1 2 3\r\nCaptionBarHeight=16\r\n"
        L"[Window.Caption]\r\nBgType=BorderFill\r\nBorderSize=0\r\nFillColor=24 60 10\r\n"
        L"[Window.Caption(Inactive)]\r\nFillColor=17 12 6\r\n";
    put(12, 6);
    resource(0, L"COLORNAMES", NULL, color, sizeof(color));
    resource(1, L"FILERESNAMES", NULL, names, sizeof(names));
    resource(2, L"PACKTHEM_VERSION", NULL, &version, sizeof(version));
    resource(3, L"SIZENAMES", NULL, size, sizeof(size));
    resource(4, L"STREAM", NULL, payload, sizeof(payload));
    resource(5, L"TEXTFILE", L"BUTTON_INI", ini, sizeof(ini));
    CHECK(cursor <= 0x1000);
    HANDLE f = CreateFileW(path, GENERIC_WRITE, 0, NULL, TRUNCATE_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    DWORD n;
    CHECK(f != INVALID_HANDLE_VALUE && WriteFile(f, image, sizeof(image), &n, NULL));
    CHECK(CloseHandle(f) && n == sizeof(image));
    return 0;
}
#define LOAD(module, symbol) \
    __typeof__(&symbol) p##symbol = (void *)GetProcAddress(module, #symbol); \
    CHECK(p##symbol != NULL)
static int draw_preview(HMODULE ux, LPCWSTR path) {
    HMODULE g = LoadLibraryW(L"gdi32.dll");
    CHECK(g);
    LOAD(g, CreateCompatibleDC);
    LOAD(g, CreateDIBSection);
    LOAD(g, SelectObject);
    LOAD(g, DeleteObject);
    LOAD(g, DeleteDC);
    LOAD(g, GetPixel);
    LOAD(g, GetBkMode);
    LOAD(g, IntersectClipRect);
    LOAD(g, GetClipBox);
    preview_fn draw = (void *)GetProcAddress(ux, MAKEINTRESOURCEA(13));
    open_nc_fn opennc = (void *)GetProcAddress(ux, MAKEINTRESOURCEA(49));
    CHECK(draw && opennc);
    CHECK(!GetProcAddress(ux, "#13") && !GetProcAddress(ux, "DrawNCPreview"));
    CHECK(!GetProcAddress(ux, "#49") && !GetProcAddress(ux, "OpenNcThemeData"));
    CHECK(!opennc(NULL, NULL) && GetLastError() == (DWORD)E_POINTER);
    HDC dc = pCreateCompatibleDC(NULL);
    BITMAPINFO info = {0};
    info.bmiHeader.biSize = sizeof(BITMAPINFOHEADER);
    info.bmiHeader.biWidth = 128;
    info.bmiHeader.biHeight = -80;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    void *bits = NULL;
    HBITMAP bitmap = pCreateDIBSection(dc, &info, DIB_RGB_COLORS, &bits, NULL, 0);
    CHECK(dc && bitmap && bits);
    memset(bits, 0, 128*80*4);
    HGDIOBJ old = pSelectObject(dc, bitmap);
    RECT r = {4,4,124,76}, before = {0}, after = {0};
    CHECK(pIntersectClipRect(dc, 8, 0, 128, 80) > 0);
    CHECK(pGetClipBox(dc, &before) > 0);
    int mode = pGetBkMode(dc);
    CHECK(draw(dc,8,&r,path,NULL,NULL,NULL,NULL) == E_INVALIDARG);
    CHECK(draw(dc,1,NULL,path,NULL,NULL,NULL,NULL) == E_POINTER);
    CHECK(draw(dc,1,&r,path,NULL,NULL,NULL,NULL) == S_OK);
    CHECK(pGetPixel(dc, 122, 6) == RGB(24,60,10));
    // GetPixel returns CLR_INVALID outside the current clip. Inspect the
    // backing DIB too, so a stray write beyond the clip cannot go unnoticed.
    CHECK(pGetPixel(dc, 6, 6) == CLR_INVALID);
    CHECK(((DWORD *)bits)[6*128+6] == 0);
    CHECK(pGetPixel(dc, 95, 62) == RGB(1,2,3));
    NONCLIENTMETRICSW metrics = {0};
    COLORREF values[31] = {0};
    values[COLOR_WINDOW] = RGB(72,31,74);
    metrics.cbSize = 480;
    CHECK(draw(dc,2,&r,path,NULL,NULL,&metrics,values) == E_INVALIDARG);
    metrics.cbSize = sizeof(metrics);
    metrics.iBorderWidth = 2;
    metrics.iCaptionHeight = 17;
    CHECK(draw(dc,2,&r,path,L"Sky",L"Normal",&metrics,values) == S_OK);
    CHECK(pGetPixel(dc, 122, 6) == RGB(17,12,6));
    CHECK(pGetPixel(dc, 95, 62) == RGB(72,31,74));
    CHECK(draw(dc,7,&r,path,NULL,NULL,NULL,NULL) == S_OK);
    CHECK(pGetClipBox(dc,&after) > 0 && !memcmp(&before,&after,sizeof(before)));
    CHECK(pGetBkMode(dc) == mode);
    pSelectObject(dc, old);
    CHECK(pDeleteObject(bitmap) && pDeleteDC(dc));
    return 0;
}

static int exercise(LPCWSTR path) {
    HMODULE ux = LoadLibraryW(L"uxtheme.dll");
    CHECK(ux);
    open_fn open_file = (void *)GetProcAddress(ux, MAKEINTRESOURCEA(2));
    close_fn close_file = (void *)GetProcAddress(ux, MAKEINTRESOURCEA(3));
    from_fn from = (void *)GetProcAddress(ux, MAKEINTRESOURCEA(16));
    verify_fn verify = (void *)GetProcAddress(ux, MAKEINTRESOURCEA(29));
    stream_fn stream = (void *)GetProcAddress(ux, "GetThemeStream");
    close_fn close_theme = (void *)GetProcAddress(ux, "CloseThemeData");
    CHECK(open_file && close_file && from && verify && stream && close_theme);
    CHECK(!GetProcAddress(ux, "#16") && !GetProcAddress(ux, "OpenThemeDataFromFile"));
    CHECK(!GetProcAddress(ux, "#29") && !GetProcAddress(ux, "CheckThemeSignature"));
    CHECK(verify(NULL) == E_POINTER && FAILED(verify(path)));
    CHECK(fixture(path) == 0 && verify(path) == S_OK);
    CHECK(draw_preview(ux, path) == 0);
    HANDLE file = NULL;
    CHECK(open_file(path, NULL, NULL, &file, 0) == S_OK && file);
    CHECK(!from(file, NULL, L"NotAClass", 0) && !from(file, NULL, L"Button", 4));
    HANDLE theme = from(file, NULL, L"Unknown;Button", 0);
    CHECK(theme && close_file(file) == S_OK && !from(file, NULL, L"Button", 0));
    BYTE raw[14];
    memset(raw, 0x55, sizeof(raw));
    CHECK(stream(theme, 1, 1, 214, (void **)(raw + 1), (DWORD *)(raw + 9), NULL) == S_OK);
    void *p, *disk;
    DWORD count;
    memcpy(&p, raw + 1, 8);
    memcpy(&count, raw + 9, 4);
    CHECK(raw[0] == 0x55 && raw[13] == 0x55 && p && count == sizeof(payload));
    CHECK(!memcmp(p, payload, sizeof(payload)));
    disk = NULL;
    count = 0x12345678;
    CHECK(stream(theme, 1, 1, 8000, &disk, &count, NULL) == E_INVALIDARG);
    CHECK(!disk && count == 0x12345678);
    HMODULE data = LoadLibraryExW(path, NULL, LOAD_LIBRARY_AS_DATAFILE);
    CHECK(data && stream(theme, 1, 1, 8000, &disk, &count, data) == S_OK);
    CHECK(disk && count == sizeof(payload) && !memcmp(disk, payload, count));
    CHECK(FreeLibrary(data));
    CHECK(stream(theme, 1, 1, 8000, &disk, &count, data) == E_HANDLE);
    CHECK(close_theme(theme) == S_OK);
    CHECK(stream(theme, 1, 1, 214, &p, &count, NULL) == E_HANDLE);
    return 0;
}
int main(void) {
    CHECK(is_port_builtin(GetModuleHandleA("kernel32.dll")));
    WCHAR tmp[MAX_PATH], file[MAX_PATH];
    CHECK(GetTempPathW(MAX_PATH, tmp) && GetTempFileNameW(tmp, L"uxs", 0, file));
    int result = exercise(file);
    CHECK(DeleteFileW(file));
    CHECK(result == 0);
    puts("PASS theme_stream");
    return 0;
}
