/* Dynamic Win64 test for corroborated wevtapi.dll!EvtIntGetClassicLogDisplayName
 * (MS-EVEN6 §3.1.4.29 EvtRpcGetClassicLogDisplayName, lib32/wevtapi.def @28).
 * Exercises built-in classic logs, non-classic channel rejection, locale strict vs
 * 0x100 fallback, odd-aligned buffers, invalid parameters/handles, and guest registry
 * DisplayNameFile/DisplayNameID resolution from a guest PE RT_MESSAGETABLE DLL. */
#ifdef _WIN32_WINNT
#undef _WIN32_WINNT
#endif
#include "check.h"

typedef HANDLE EVT_HANDLE;
typedef BOOL (WINAPI *EvtIntGetClassicLogDisplayNameFn)(
    EVT_HANDLE Session,
    LPCWSTR LogName,
    LCID Locale,
    DWORD Flags,
    DWORD BufferSize,
    LPWSTR Buffer,
    PDWORD BufferUsed);
typedef EVT_HANDLE (WINAPI *EvtOpenSessionFn)(DWORD, PVOID, DWORD, DWORD);
typedef EVT_HANDLE (WINAPI *EvtQueryFn)(EVT_HANDLE, LPCWSTR, LPCWSTR, DWORD);
typedef BOOL (WINAPI *EvtCloseFn)(EVT_HANDLE);

typedef LSTATUS (WINAPI *RegCreateKeyExWFn)(
    HKEY, LPCWSTR, DWORD, LPWSTR, DWORD, REGSAM, PVOID, PHKEY, LPDWORD);
typedef LSTATUS (WINAPI *RegSetValueExWFn)(HKEY, LPCWSTR, DWORD, DWORD, const BYTE *, DWORD);
typedef LSTATUS (WINAPI *RegCloseKeyFn)(HKEY);
typedef LSTATUS (WINAPI *RegDeleteKeyWFn)(HKEY, LPCWSTR);

static BOOL wbuf_eq(const BYTE *p, LPCWSTR expected) {
    size_t len = wcslen(expected) + 1;
    return memcmp(p, expected, len * sizeof(WCHAR)) == 0;
}

static DWORD write_msg_table_blob(BYTE *dst, DWORD msg_id, LPCWSTR text) {
    DWORD text_bytes = (DWORD)((wcslen(text) + 1) * sizeof(WCHAR));
    WORD entry_len = (WORD)((4u + text_bytes + 3u) & ~3u);
    DWORD num_blocks = 1;
    DWORD offset_entries = 16;
    WORD flags = 0x0001; /* MESSAGE_RESOURCE_UNICODE */

    memcpy(dst + 0, &num_blocks, 4);
    memcpy(dst + 4, &msg_id, 4);
    memcpy(dst + 8, &msg_id, 4);
    memcpy(dst + 12, &offset_entries, 4);
    memcpy(dst + 16, &entry_len, 2);
    memcpy(dst + 18, &flags, 2);
    memcpy(dst + 20, text, text_bytes);
    return 16u + entry_len;
}

static int write_message_dll(WCHAR *out_path, DWORD msg_id, LPCWSTR en_text, LPCWSTR de_text) {
    static ULONGLONG words[0x3000 / 8];
    memset(words, 0, sizeof(words));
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
    rsrc->Misc.VirtualSize = 0x2000;
    rsrc->SizeOfRawData = 0x2000;
    rsrc->VirtualAddress = 0x1000;
    rsrc->PointerToRawData = 0x1000;
    rsrc->Characteristics = IMAGE_SCN_CNT_INITIALIZED_DATA | IMAGE_SCN_MEM_READ;

    /* Root (type=11 RT_MESSAGETABLE) -> Name (id=1) -> Langs (0x0407, 0x0409) */
    IMAGE_RESOURCE_DIRECTORY *root = (void *)(image + 0x1000);
    root->NumberOfIdEntries = 1;
    IMAGE_RESOURCE_DIRECTORY_ENTRY *type_e = (void *)(root + 1);
    type_e->Id = 11;
    type_e->OffsetToData = 0x80000000u | 0x20u;

    IMAGE_RESOURCE_DIRECTORY *names = (void *)(image + 0x1020);
    names->NumberOfIdEntries = 1;
    IMAGE_RESOURCE_DIRECTORY_ENTRY *name_e = (void *)(names + 1);
    name_e->Id = 1;
    name_e->OffsetToData = 0x80000000u | 0x40u;

    IMAGE_RESOURCE_DIRECTORY *langs = (void *)(image + 0x1040);
    langs->NumberOfIdEntries = 2;
    IMAGE_RESOURCE_DIRECTORY_ENTRY *lang_e = (void *)(langs + 1);
    lang_e[0].Id = 0x0407; /* de-DE */
    lang_e[0].OffsetToData = 0x70u;
    lang_e[1].Id = 0x0409; /* en-US */
    lang_e[1].OffsetToData = 0x80u;

    DWORD de_size = write_msg_table_blob(image + 0x1100, msg_id, de_text);
    DWORD en_size = write_msg_table_blob(image + 0x1200, msg_id, en_text);

    IMAGE_RESOURCE_DATA_ENTRY *de_data = (void *)(image + 0x1070);
    de_data->OffsetToData = 0x1100;
    de_data->Size = de_size;

    IMAGE_RESOURCE_DATA_ENTRY *en_data = (void *)(image + 0x1080);
    en_data->OffsetToData = 0x1200;
    en_data->Size = en_size;

    WCHAR temp[MAX_PATH];
    DWORD n = GetTempPathW(MAX_PATH, temp);
    CHECK(n && n < MAX_PATH - 16 && temp[0] != L'Z' && temp[0] != L'z');
    CHECK(GetTempFileNameW(temp, L"evm", 0, out_path));
    HANDLE h = CreateFileW(
        out_path, GENERIC_WRITE, 0, NULL, TRUNCATE_EXISTING, FILE_ATTRIBUTE_NORMAL, NULL);
    CHECK(h != INVALID_HANDLE_VALUE);
    DWORD written = 0;
    CHECK(WriteFile(h, image, sizeof(words), &written, NULL));
    CHECK(CloseHandle(h) && written == sizeof(words));
    return 0;
}

int main(void) {
    CHECK(is_port_builtin(GetModuleHandleW(L"kernel32.dll")));

    HMODULE wevt = LoadLibraryW(L"wevtapi.dll");
    HMODULE adv = LoadLibraryW(L"advapi32.dll");
    CHECK(wevt && is_port_builtin(wevt) && adv && is_port_builtin(adv));

    EvtIntGetClassicLogDisplayNameFn pGetDisplay =
        (void *)GetProcAddress(wevt, "EvtIntGetClassicLogDisplayName");
    EvtOpenSessionFn pOpenSession = (void *)GetProcAddress(wevt, "EvtOpenSession");
    EvtQueryFn pQuery = (void *)GetProcAddress(wevt, "EvtQuery");
    EvtCloseFn pClose = (void *)GetProcAddress(wevt, "EvtClose");
    CHECK(pGetDisplay && pOpenSession && pQuery && pClose);

    RegCreateKeyExWFn pRegCreateKeyExW = (void *)GetProcAddress(adv, "RegCreateKeyExW");
    RegSetValueExWFn pRegSetValueExW = (void *)GetProcAddress(adv, "RegSetValueExW");
    RegCloseKeyFn pRegCloseKey = (void *)GetProcAddress(adv, "RegCloseKey");
    RegDeleteKeyWFn pRegDeleteKeyW = (void *)GetProcAddress(adv, "RegDeleteKeyW");
    CHECK(pRegCreateKeyExW && pRegSetValueExW && pRegCloseKey && pRegDeleteKeyW);

    EVT_HANDLE sess = pOpenSession(1 /* EvtRpcLogin */, NULL, 0, 0);
    CHECK(sess);

    /* 1. Built-in classic logs: sizing, odd alignment, guard bytes, local session. */
    static const struct {
        LPCWSTR query;
        LPCWSTR expected;
    } builtins[] = {
        { L"Application", L"Application" },
        { L"system", L"System" },
        { L"SECURITY", L"Security" },
    };
    for (size_t i = 0; i < sizeof(builtins) / sizeof(builtins[0]); ++i) {
        BYTE name_raw[64];
        size_t qbytes = (wcslen(builtins[i].query) + 1) * sizeof(WCHAR);
        name_raw[0] = 0x55;
        memcpy(name_raw + 1, builtins[i].query, qbytes);

        BYTE used_raw[6];
        memset(used_raw, 0xaa, sizeof(used_raw));
        PDWORD used_ptr = (PDWORD)(used_raw + 1);

        CHECK(!pGetDisplay(sess, (LPCWSTR)(name_raw + 1), 0, 0, 0, NULL, used_ptr));
        CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER);
        DWORD needed = 0;
        memcpy(&needed, used_raw + 1, sizeof(needed));
        CHECK(needed == wcslen(builtins[i].expected) + 1);
        CHECK(used_raw[0] == 0xaa && used_raw[5] == 0xaa);

        BYTE short_buf[64];
        memset(short_buf, 0xcc, sizeof(short_buf));
        CHECK(!pGetDisplay(NULL, (LPCWSTR)(name_raw + 1), 0x0409, 0, needed - 1,
                           (LPWSTR)(short_buf + 1), used_ptr));
        CHECK(GetLastError() == ERROR_INSUFFICIENT_BUFFER);
        for (size_t k = 0; k < sizeof(short_buf); ++k) {
            CHECK(short_buf[k] == 0xcc);
        }

        BYTE out_buf[64];
        memset(out_buf, 0x77, sizeof(out_buf));
        CHECK(pGetDisplay(sess, (LPCWSTR)(name_raw + 1), 0, 0, needed,
                          (LPWSTR)(out_buf + 1), used_ptr));
        CHECK(out_buf[0] == 0x77 && out_buf[1 + needed * 2] == 0x77);
        CHECK(wbuf_eq(out_buf + 1, builtins[i].expected));
    }

    /* 2. Strict locale rejection vs 0x100 best-effort fallback on built-in classic log. */
    WCHAR wbuf[128];
    DWORD used = 0;
    CHECK(!pGetDisplay(NULL, L"System", 0x040C, 0, 128, wbuf, &used));
    CHECK(GetLastError() == ERROR_NOT_FOUND);
    CHECK(pGetDisplay(NULL, L"System", 0x040C, 0x100, 128, wbuf, &used));
    CHECK(used == 7 && wcscmp(wbuf, L"System") == 0);

    /* 3. Non-classic Crimson channels and missing logs fail with ERROR_NOT_FOUND. */
    static const LPCWSTR non_classic[] = {
        L"Setup",
        L"ForwardedEvents",
        L"Microsoft-Windows-Eventlog/Operational",
        L"ZeroEvtMoreMissingClassicLog",
    };
    for (size_t i = 0; i < sizeof(non_classic) / sizeof(non_classic[0]); ++i) {
        CHECK(!pGetDisplay(NULL, non_classic[i], 0, 0, 128, wbuf, &used));
        CHECK(GetLastError() == ERROR_NOT_FOUND);
    }

    /* 4. Negative parameter and handle checks. */
    CHECK(!pGetDisplay(NULL, NULL, 0, 0, 128, wbuf, &used) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pGetDisplay(NULL, L"System", 0, 0, 128, wbuf, NULL) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pGetDisplay(NULL, L"System", 0, 0, 128, NULL, &used) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pGetDisplay(NULL, L"System", 0, 1, 128, wbuf, &used) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pGetDisplay(NULL, L"System", 0, 0x101, 128, wbuf, &used) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pGetDisplay(NULL, L"", 0, 0, 128, wbuf, &used) && GetLastError() == ERROR_INVALID_PARAMETER);
    CHECK(!pGetDisplay(NULL, L"System\\Sub", 0, 0, 128, wbuf, &used) && GetLastError() == ERROR_INVALID_PARAMETER);

    WCHAR too_long[514];
    for (int i = 0; i < 513; ++i) too_long[i] = L'A';
    too_long[513] = 0;
    CHECK(!pGetDisplay(NULL, too_long, 0, 0, 128, wbuf, &used) && GetLastError() == ERROR_INVALID_PARAMETER);

    CHECK(!pGetDisplay((EVT_HANDLE)(UINT_PTR)0xdeadbeef, L"System", 0, 0, 128, wbuf, &used));
    CHECK(GetLastError() == ERROR_INVALID_HANDLE);

    EVT_HANDLE q = pQuery(NULL, L"System", NULL, 1 /* EvtQueryChannelPath */);
    CHECK(q);
    CHECK(!pGetDisplay(q, L"System", 0, 0, 128, wbuf, &used) && GetLastError() == ERROR_INVALID_HANDLE);
    CHECK(pClose(q));

    /* 5. Guest registry DisplayNameFile + DisplayNameID with guest PE RT_MESSAGETABLE DLL. */
    WCHAR dll_path[MAX_PATH];
    CHECK(write_message_dll(dll_path, 0x0101u, L"Guest Classic EN\r\n", L"Gast Klassisch DE") == 0);

    static const WCHAR custom_log[] = L"ZeroEvtMoreCustom";
    static const WCHAR custom_key[] = L"SYSTEM\\CurrentControlSet\\Services\\EventLog\\ZeroEvtMoreCustom";
    HKEY hkey = NULL;
    CHECK(pRegCreateKeyExW(
              HKEY_LOCAL_MACHINE, custom_key, 0, NULL, 0, KEY_WRITE, NULL, &hkey, NULL) ==
          ERROR_SUCCESS);

    /* Missing DisplayNameFile/DisplayNameID -> ERROR_INVALID_DATA. */
    CHECK(!pGetDisplay(NULL, custom_log, 0x0409, 0, 128, wbuf, &used));
    CHECK(GetLastError() == ERROR_INVALID_DATA);

    DWORD msg_id = 0x0101u;
    CHECK(pRegSetValueExW(
              hkey, L"DisplayNameFile", 0, REG_SZ, (const BYTE *)dll_path,
              (DWORD)((wcslen(dll_path) + 1) * sizeof(WCHAR))) == ERROR_SUCCESS);
    CHECK(pRegSetValueExW(
              hkey, L"DisplayNameID", 0, REG_DWORD, (const BYTE *)&msg_id, sizeof(msg_id)) ==
          ERROR_SUCCESS);

    /* Exact en-US and de-DE lookups. */
    CHECK(pGetDisplay(sess, custom_log, 0x0409, 0, 128, wbuf, &used));
    CHECK(wcscmp(wbuf, L"Guest Classic EN") == 0 && used == wcslen(L"Guest Classic EN") + 1);

    CHECK(pGetDisplay(sess, custom_log, 0x0407, 0, 128, wbuf, &used));
    CHECK(wcscmp(wbuf, L"Gast Klassisch DE") == 0 && used == wcslen(L"Gast Klassisch DE") + 1);

    /* Strict de-CH / fr-FR fail; 0x100 fallback hits primary language (de-DE) or en-US. */
    CHECK(!pGetDisplay(NULL, custom_log, 0x0807, 0, 128, wbuf, &used) && GetLastError() == ERROR_NOT_FOUND);
    CHECK(pGetDisplay(NULL, custom_log, 0x0807, 0x100, 128, wbuf, &used));
    CHECK(wcscmp(wbuf, L"Gast Klassisch DE") == 0);

    CHECK(!pGetDisplay(NULL, custom_log, 0x040C, 0, 128, wbuf, &used) && GetLastError() == ERROR_NOT_FOUND);
    CHECK(pGetDisplay(NULL, custom_log, 0x040C, 0x100, 128, wbuf, &used));
    CHECK(wcscmp(wbuf, L"Guest Classic EN") == 0);

    /* REG_EXPAND_SZ expansion using guest environment variable. */
    CHECK(SetEnvironmentVariableW(L"ZERO_EVTMORE_DLL", dll_path));
    static const WCHAR env_expr[] = L"%ZERO_EVTMORE_DLL%";
    CHECK(pRegSetValueExW(
              hkey, L"DisplayNameFile", 0, REG_EXPAND_SZ, (const BYTE *)env_expr,
              (DWORD)(sizeof(env_expr))) == ERROR_SUCCESS);
    CHECK(pGetDisplay(NULL, custom_log, 0x0409, 0, 128, wbuf, &used));
    CHECK(wcscmp(wbuf, L"Guest Classic EN") == 0);
    CHECK(SetEnvironmentVariableW(L"ZERO_EVTMORE_DLL", NULL));

    /* Host Unix path rejected with ERROR_INVALID_DATA; missing guest DLL -> ERROR_NOT_FOUND. */
    static const WCHAR bad_unix[] = L"/etc/passwd";
    CHECK(pRegSetValueExW(
              hkey, L"DisplayNameFile", 0, REG_SZ, (const BYTE *)bad_unix, sizeof(bad_unix)) ==
          ERROR_SUCCESS);
    CHECK(!pGetDisplay(NULL, custom_log, 0x0409, 0, 128, wbuf, &used) && GetLastError() == ERROR_INVALID_DATA);

    static const WCHAR missing_dll[] = L"C:\\Windows\\System32\\zero_evtmore_missing.dll";
    CHECK(pRegSetValueExW(
              hkey, L"DisplayNameFile", 0, REG_SZ, (const BYTE *)missing_dll,
              sizeof(missing_dll)) == ERROR_SUCCESS);
    CHECK(!pGetDisplay(NULL, custom_log, 0x0409, 0, 128, wbuf, &used) && GetLastError() == ERROR_NOT_FOUND);

    CHECK(pRegCloseKey(hkey) == ERROR_SUCCESS);
    CHECK(pRegDeleteKeyW(HKEY_LOCAL_MACHINE, custom_key) == ERROR_SUCCESS);
    CHECK(DeleteFileW(dll_path));
    CHECK(pClose(sess));

    puts("PASS zero_evtmore");
    return 0;
}
