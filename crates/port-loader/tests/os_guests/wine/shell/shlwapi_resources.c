/* Data-only PE with adjacent RT_STRING entries and a hidden dialog.
 * Callbacks close the dialog synchronously before it can be shown. */
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"

#define BIND(module, fn)                                         \
    __typeof__(&fn) p##fn = (void *)GetProcAddress(module, #fn); \
    CHECK(p##fn)

typedef INT_PTR(WINAPI *CheckExW)(HWND, HINSTANCE, LPCWSTR, DLGPROC, LPARAM, INT_PTR, LPCWSTR);
typedef INT_PTR(WINAPI *CheckExA)(HWND, HINSTANCE, LPCSTR, DLGPROC, LPARAM, INT_PTR, LPCSTR);
typedef HRESULT(WINAPI *Indirect)(LPCWSTR, LPWSTR, UINT, void **);
typedef HRESULT(WINAPI *RegUI)(HKEY, LPCWSTR, LPWSTR, DWORD);
typedef LSTATUS(WINAPI *DeleteValue)(HKEY, LPCWSTR, LPCWSTR);

static const WCHAR first[] = L"R\u00e9sum\u00e9 \u2726";
static const WCHAR second[] = L"Second";
static const WORD dialog_template[] = {0,      0x8000, 0, 0, 1, 0,  0,  80,     16,     0,    0, 0, 3,
                                       0x5000, 0,      0, 1, 1, 78, 12, 0x1202, 0xffff, 0x80, 0, 0};

static int write_module(WCHAR *file, HMODULE *module) {
    static ULONGLONG words[0x3000 / 8];
    BYTE *image = (BYTE *)words;
    IMAGE_DOS_HEADER *dos = (IMAGE_DOS_HEADER *)image;
    dos->e_magic = IMAGE_DOS_SIGNATURE;
    dos->e_lfanew = 0x80;
    IMAGE_NT_HEADERS64 *nt = (IMAGE_NT_HEADERS64 *)(image + dos->e_lfanew);
    nt->Signature = IMAGE_NT_SIGNATURE;
    nt->FileHeader.Machine = IMAGE_FILE_MACHINE_AMD64;
    nt->FileHeader.NumberOfSections = 1;
    nt->FileHeader.SizeOfOptionalHeader = sizeof(nt->OptionalHeader);
    nt->FileHeader.Characteristics =
        IMAGE_FILE_DLL | IMAGE_FILE_EXECUTABLE_IMAGE | IMAGE_FILE_LARGE_ADDRESS_AWARE;
    nt->OptionalHeader.Magic = IMAGE_NT_OPTIONAL_HDR64_MAGIC;
    nt->OptionalHeader.SizeOfInitializedData = 0x2000;
    nt->OptionalHeader.ImageBase = 0x180000000ULL;
    nt->OptionalHeader.MajorOperatingSystemVersion = 6;
    nt->OptionalHeader.MajorSubsystemVersion = 6;
    nt->OptionalHeader.Subsystem = IMAGE_SUBSYSTEM_WINDOWS_GUI;
    nt->OptionalHeader.SectionAlignment = 0x1000;
    nt->OptionalHeader.FileAlignment = 0x200;
    nt->OptionalHeader.SizeOfImage = sizeof(words);
    nt->OptionalHeader.SizeOfHeaders = 0x200;
    nt->OptionalHeader.NumberOfRvaAndSizes = IMAGE_NUMBEROF_DIRECTORY_ENTRIES;
    nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_RESOURCE].VirtualAddress = 0x1000;
    nt->OptionalHeader.DataDirectory[IMAGE_DIRECTORY_ENTRY_RESOURCE].Size = 0x2000;
    IMAGE_SECTION_HEADER *rsrc = IMAGE_FIRST_SECTION(nt);
    memcpy(rsrc->Name, ".rsrc", 5);
    rsrc->Misc.VirtualSize = rsrc->SizeOfRawData = 0x2000;
    rsrc->VirtualAddress = 0x1000;
    rsrc->PointerToRawData = 0x1000;
    rsrc->Characteristics = IMAGE_SCN_CNT_INITIALIZED_DATA | IMAGE_SCN_MEM_READ;
    IMAGE_RESOURCE_DIRECTORY *root = (void *)(image + 0x1000);
    root->NumberOfIdEntries = 2;
    IMAGE_RESOURCE_DIRECTORY_ENTRY *types = (void *)(root + 1);
    for (unsigned i = 0; i < 2; ++i) {
        DWORD base = i ? 0x80 : 0x20;
        types[i].Id = i ? 6 : 5;
        types[i].OffsetToData = 0x80000000 | base;
        IMAGE_RESOURCE_DIRECTORY *names = (void *)(image + 0x1000 + base);
        names->NumberOfIdEntries = 1;
        IMAGE_RESOURCE_DIRECTORY_ENTRY *id = (void *)(names + 1);
        id->Id = i ? (701 >> 4) + 1 : 740;
        id->OffsetToData = 0x80000000 | (base + 0x20);
        IMAGE_RESOURCE_DIRECTORY *langs = (void *)(image + 0x1020 + base);
        langs->NumberOfIdEntries = 1;
        IMAGE_RESOURCE_DIRECTORY_ENTRY *language = (void *)(langs + 1);
        language->Id = 0x409;
        language->OffsetToData = base + 0x40;
        IMAGE_RESOURCE_DATA_ENTRY *data = (void *)(image + 0x1040 + base);
        data->OffsetToData = i ? 0x1200 : 0x1100;
        if (!i) {
            data->Size = sizeof(dialog_template);
            memcpy(image + data->OffsetToData, dialog_template, data->Size);
        } else {
            WORD *start = (void *)(image + data->OffsetToData), *p = start;
            for (unsigned j = 0; j < 16; ++j) {
                const WCHAR *s = j == 13 ? first : j == 14 ? second : L"";
                WORD count = (WORD)wcslen(s);
                *p++ = count;
                memcpy(p, s, 2 * count);
                p += count;
            }
            data->Size = (DWORD)(2 * (p - start));
        }
    }
    WCHAR temp[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, temp);
    CHECK(n && n < MAX_PATH - 16 && temp[0] != 'Z' && temp[0] != 'z');
    CHECK(GetTempFileNameW(temp, L"shr", 0, file));
    HANDLE h = CreateFileW(file, GENERIC_WRITE, 0, NULL, TRUNCATE_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(h != INVALID_HANDLE_VALUE);
    DWORD written = 0;
    CHECK(WriteFile(h, image, sizeof(words), &written, NULL));
    CHECK(CloseHandle(h) && written == sizeof(words));
    *module = LoadLibraryExW(file, NULL, LOAD_LIBRARY_AS_DATAFILE);
    CHECK(*module && ((UINT_PTR)*module & 3) == 1);
    HRSRC r = FindResourceW(*module, MAKEINTRESOURCEW(740), MAKEINTRESOURCEW(5));
    CHECK(r && SizeofResource(*module, r) == sizeof(dialog_template));
    r = FindResourceW(*module, MAKEINTRESOURCEW(44), MAKEINTRESOURCEW(6));
    CHECK(r && SizeofResource(*module, r) == 32 + sizeof(first) + sizeof(second) - 4);
    return 0;
}

static __typeof__(&CheckDlgButton) check_button;
static __typeof__(&IsWindowVisible) visible;
static __typeof__(&SendMessageW) send_message;
static __typeof__(&EndDialog) end_dialog;
static LPARAM magic = (LPARAM)0x12345678abcdef01ULL;
static int observed;
static BOOL enable_flag;

static INT_PTR CALLBACK finish(HWND hwnd, UINT msg, WPARAM wp, LPARAM lp) {
    if (msg == WM_INITDIALOG) {
        observed = lp == magic && !visible(hwnd) ? 1 : -1;
        if (enable_flag && !check_button(hwnd, 0x1202, BST_CHECKED))
            observed = -2;
        send_message(hwnd, WM_COMMAND, enable_flag ? IDYES : IDNO, 0);
        if (observed != 2)
            end_dialog(hwnd, -4);
        return TRUE;
    }
    if (msg == WM_COMMAND) {
        observed = observed == 1 && wp == (enable_flag ? IDOK : IDCANCEL) ? 2 : -3;
        end_dialog(hwnd, 23);
        return TRUE;
    }
    return FALSE;
}

static void reference(WCHAR *out, LPCWSTR file, LPCWSTR suffix) {
    out[0] = '@';
    wcscpy(out + 1, file);
    wcscat(out, suffix);
}

static int verify(HMODULE module, LPCWSTR file) {
    HMODULE api = LoadLibraryW(L"shlwapi.dll"), reg = LoadLibraryW(L"advapi32.dll"),
            user = LoadLibraryW(L"user32.dll");
    CHECK(api && reg && user);
    BIND(reg, RegCreateKeyExW);
    BIND(reg, RegSetValueExW);
    BIND(reg, RegCloseKey);
    BIND(reg, RegDeleteKeyW);
    BIND(user, CheckDlgButton);
    BIND(user, SendMessageW);
    BIND(user, EndDialog);
    BIND(user, IsWindowVisible);
    check_button = pCheckDlgButton;
    send_message = pSendMessageW;
    end_dialog = pEndDialog;
    visible = pIsWindowVisible;
    Indirect read = (void *)GetProcAddress(api, "SHLoadIndirectString");
    RegUI read_registry = (void *)GetProcAddress(api, MAKEINTRESOURCEA(439));
    CheckExW check_w = (void *)GetProcAddress(api, MAKEINTRESOURCEA(292));
    CheckExA check_a = (void *)GetProcAddress(api, MAKEINTRESOURCEA(291));
    DeleteValue remove_value = (void *)GetProcAddress(api, "SHDeleteValueW");
    CHECK(read && read_registry && check_w && check_a && remove_value);
    CHECK((void *)read == (void *)GetProcAddress(api, MAKEINTRESOURCEA(487)));

    WCHAR line[512];
    BYTE guarded[128];
    memset(guarded, 0xcc, sizeof(guarded));
    reference(line, file, L",-701;v7");
    CHECK(read(line, (WCHAR *)(void *)(guarded + 1), 63, NULL) == S_OK);
    CHECK(!memcmp(guarded + 1, first, sizeof(first)));
    CHECK(guarded[0] == 0xcc && guarded[1 + sizeof(first)] == 0xcc);
    reference(line, file, L",-702");
    CHECK(read(line, line, 512, NULL) == S_OK && !wcscmp(line, second));
    reference(line, file, L",-703");
    CHECK(read(line, line, 512, NULL) == E_FAIL && !*line);

    HKEY root = NULL;
    const WCHAR branch[] = L"Software\\{7d84a708-420f-42e8-bf14-a020559e98ea}";
    DWORD disposition = 0;
    CHECK(!pRegCreateKeyExW(HKEY_CURRENT_USER, branch, 0, NULL, REG_OPTION_VOLATILE, KEY_ALL_ACCESS, NULL,
                            &root, &disposition));
    CHECK(disposition == REG_CREATED_NEW_KEY);
    reference(line, file, L",-701;v1");
    CHECK(!pRegSetValueExW(root, L"label", 0, REG_SZ, (const BYTE *)line, 2 * (DWORD)(wcslen(line) + 1)));
    HRESULT hr = read_registry(root, L"label", line, 512);
    CHECK(!pRegCloseKey(root));
    CHECK(!pRegDeleteKeyW(HKEY_CURRENT_USER, branch));
    CHECK(hr == S_OK && !wcscmp(line, first));

    const WCHAR suppress[] =
        L"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\LowRegistry\\DontShowMeThisDialogAgain";
    const WCHAR id[] = L"{9d32d7b3-ca0f-4ff7-b756-a79ee51a7bb1}";
    const char ansi_id[] = "{9d32d7b3-ca0f-4ff7-b756-a79ee51a7bb1}";
    enable_flag = TRUE;
    CHECK(check_w(NULL, module, MAKEINTRESOURCEW(740), finish, magic, 71, id) == 23);
    CHECK(observed == 2);
    CHECK(check_a(NULL, module, MAKEINTRESOURCEA(65000), NULL, 0, 0x123456789LL, ansi_id) == 0x123456789LL);
    CHECK(remove_value(HKEY_CURRENT_USER, suppress, id) == ERROR_SUCCESS);
    enable_flag = FALSE;
    observed = 0;
    CHECK(check_a(NULL, module, MAKEINTRESOURCEA(740), finish, magic, 72, ansi_id) == 23);
    CHECK(observed == 2);
    CHECK(check_w(NULL, module, MAKEINTRESOURCEW(65000), NULL, 0, 74, id) == -1);
    CHECK(FreeLibrary(api) && FreeLibrary(reg) && FreeLibrary(user));
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));
    WCHAR file[MAX_PATH];
    HMODULE module;
    CHECK(!write_module(file, &module));
    int result = verify(module, file);
    CHECK(FreeLibrary(module));
    CHECK(DeleteFileW(file));
    CHECK(!result);
    puts("PASS shlwapi_resources");
    return 0;
}
